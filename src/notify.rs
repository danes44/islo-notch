//! Notifications in the island, read with Windows' UserNotificationListener.
//!
//! Windows only lets apps with a *package identity* read notifications, so
//! this works once Islo is registered as a sparse package (Settings >
//! Notifications > Set up, see package.rs). Without identity the module
//! reports itself unavailable and Islo runs exactly as before.
//!
//! Changes are pushed by the `NotificationChanged` event where Windows allows
//! it for desktop apps; otherwise the thread checks every 2 seconds (cheap:
//! one call that returns the current list), and only while the module is on.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::Management::*;
use windows::UI::Notifications::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub aumid: String,
    pub title: String,
    pub body: String,
    /// 100 ns ticks since 1601 (same clock as FILETIME)
    pub time: i64,
    /// The sending app's own icon, ICON x ICON straight RGBA (None: Windows has none).
    pub icon: Option<std::sync::Arc<Vec<u8>>>,
}

/// Size of the app icons read for notifications (logical px in the island: 24,
/// so this stays sharp up to 200% display scale).
pub const ICON: u32 = 48;

type Icons = std::collections::HashMap<String, Option<std::sync::Arc<Vec<u8>>>>;

/// The app's logo as Windows shows it (package logo, or the icon of the app's
/// shortcut), decoded once per app and kept for the session.
fn app_icon(info: &windows::ApplicationModel::AppInfo) -> Option<std::sync::Arc<Vec<u8>>> {
    use windows::Graphics::Imaging::*;
    // asked bigger than shown, so a logo that's mostly empty margin still has
    // enough pixels once its margin is trimmed
    let size = windows::Foundation::Size { Width: (ICON * 3) as f32, Height: (ICON * 3) as f32 };
    let stream = info.DisplayInfo().ok()?.GetLogo(size).ok()?.OpenReadAsync().ok()?.join().ok()?;
    let decoder = BitmapDecoder::CreateAsync(&stream).ok()?.join().ok()?;
    // ICON x ICON pixels of the logo scaled to `scaled`, from (x, y)
    let decode = |scaled: u32, x: u32, y: u32| -> Option<Vec<u8>> {
        let t = BitmapTransform::new().ok()?;
        t.SetScaledWidth(scaled).ok()?;
        t.SetScaledHeight(scaled).ok()?;
        t.SetBounds(BitmapBounds { X: x, Y: y, Width: ICON, Height: ICON }).ok()?;
        t.SetInterpolationMode(BitmapInterpolationMode::Fant).ok()?;
        let data = decoder
            .GetPixelDataTransformedAsync(BitmapPixelFormat::Rgba8, BitmapAlphaMode::Straight, &t, ExifOrientationMode::IgnoreExifOrientation, ColorManagementMode::DoNotColorManage)
            .ok()?
            .join()
            .ok()?;
        let px = data.DetachPixelData().ok()?.to_vec();
        (px.len() == (ICON * ICON * 4) as usize).then_some(px)
    };
    let px = decode(ICON, 0, 0)?;
    // the glyph fills the icon: many logos are a small mark in a wide empty
    // margin (WhatsApp's is), which looks tiny next to the others
    let px = match glyph_square(&px, ICON) {
        None => return None, // an empty (fully transparent) logo is no logo
        Some((x, y, side)) if side + 2 < ICON => {
            let scaled = ((ICON * ICON) as f32 / side as f32).round() as u32;
            let k = scaled as f32 / ICON as f32;
            let (sx, sy) = ((x as f32 * k).round() as u32, (y as f32 * k).round() as u32);
            decode(scaled, sx.min(scaled - ICON), sy.min(scaled - ICON)).unwrap_or(px)
        }
        Some(_) => px,
    };
    Some(std::sync::Arc::new(px))
}

/// The smallest square (x, y, side) of an n x n RGBA image that holds every
/// visible pixel, with a pixel to spare, kept inside the image. None: nothing
/// visible.
fn glyph_square(px: &[u8], n: u32) -> Option<(u32, u32, u32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (n, n, 0, 0);
    for (k, p) in px.chunks_exact(4).enumerate() {
        if p[3] > 16 {
            let (x, y) = (k as u32 % n, k as u32 / n);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    if x0 > x1 {
        return None;
    }
    let side = ((x1 - x0).max(y1 - y0) + 3).min(n);
    // centered on the glyph, then moved back inside the image if it spills
    let place = |lo: u32, hi: u32| ((lo + hi + 1) / 2).saturating_sub(side / 2).min(n - side);
    Some((place(x0, x1), place(y0, y1), side))
}

impl Note {
    /// Incoming calls arrive as notifications from Teams, WhatsApp, Phone Link, Zoom...
    pub fn is_call(&self) -> bool {
        let t = format!("{} {}", self.title, self.body).to_lowercase();
        t.contains("incoming call") || t.contains("incoming voice call") || t.contains("incoming video call") || t.contains("is calling")
            || t.contains("panggilan masuk") // Indonesian Windows
    }
}

pub enum Event {
    /// No package identity, or the listener isn't available on this Windows.
    Unavailable,
    /// The user hasn't allowed Islo to read notifications (yet).
    NeedsAccess,
    Denied,
    List(Vec<Note>),
}

pub enum Cmd {
    Stop,
}

/// True when Islo runs with a package identity (registered sparse package).
pub fn has_identity() -> bool {
    use windows::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE;
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    let mut len = 0u32;
    let r = unsafe { GetCurrentPackageFullName(&mut len, None) };
    r != APPMODEL_ERROR_NO_PACKAGE
}

/// Ask Windows to show the "allow Islo to access your notifications" prompt.
/// Completion is reported through `done(allowed)` on a thread-pool thread.
pub fn request_access(done: impl Fn(bool) + Send + 'static) {
    let Ok(l) = UserNotificationListener::Current() else { return done(false) };
    let Ok(op) = l.RequestAccessAsync() else { return done(false) };
    let _ = op.SetCompleted(&windows_future::AsyncOperationCompletedHandler::new(move |op: windows::core::Ref<'_, windows_future::IAsyncOperation<UserNotificationListenerAccessStatus>>, _| {
        let ok = op.as_ref().and_then(|o| o.GetResults().ok()) == Some(UserNotificationListenerAccessStatus::Allowed);
        done(ok);
        Ok(())
    }));
}

pub fn start(cb: impl Fn(Event) + Send + Sync + 'static) -> Sender<Cmd> {
    let (tx, rx) = channel::<Cmd>();
    let tx2 = tx.clone();
    let _ = std::thread::Builder::new()
        .name("islo-notify".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            unsafe {
                let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
            }
            let cb: std::sync::Arc<dyn Fn(Event) + Send + Sync> = std::sync::Arc::new(cb);
            if !has_identity() {
                cb(Event::Unavailable);
                return;
            }
            let _ = run(rx, tx2, cb.clone()).map_err(|_| cb(Event::Unavailable));
        });
    tx
}

fn read(l: &UserNotificationListener, icons: &mut Icons) -> windows::core::Result<Vec<Note>> {
    let list = l.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    let generic = KnownNotificationBindings::ToastGeneric()?;
    let mut out = Vec::new();
    for n in list {
        let id = n.Id().unwrap_or(0);
        let (app, aumid, icon) = n
            .AppInfo()
            .map(|a| {
                let name = a.DisplayInfo().and_then(|d| d.DisplayName()).map(|s| s.to_string()).unwrap_or_default();
                let aumid = a.AppUserModelId().map(|s| s.to_string()).unwrap_or_default();
                let key = if aumid.is_empty() { name.clone() } else { aumid.clone() };
                let icon = icons.entry(key).or_insert_with(|| app_icon(&a)).clone();
                (name, aumid, icon)
            })
            .unwrap_or_default();
        let texts: Vec<String> = n
            .Notification()
            .and_then(|x| x.Visual())
            .and_then(|v| v.GetBinding(&generic))
            .and_then(|b| b.GetTextElements())
            .map(|els| els.into_iter().filter_map(|t| t.Text().ok().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        // one tidy line each: no line breaks, no emoji boxes
        let title = crate::system::display_text(&texts.first().cloned().unwrap_or_default(), 120);
        let body = crate::system::display_text(&texts.iter().skip(1).cloned().collect::<Vec<_>>().join(" "), 200);
        let app = crate::system::display_text(&app, 40);
        let time = n.CreationTime().map(|t| t.UniversalTime).unwrap_or(0);
        out.push(Note { id, app, aumid, title, body, time, icon });
    }
    // newest first
    out.sort_by(|a, b| b.time.cmp(&a.time));
    Ok(out)
}

fn run(rx: Receiver<Cmd>, tx: Sender<Cmd>, cb: std::sync::Arc<dyn Fn(Event) + Send + Sync>) -> windows::core::Result<()> {
    let l = UserNotificationListener::Current()?;
    match l.GetAccessStatus()? {
        UserNotificationListenerAccessStatus::Allowed => {}
        UserNotificationListenerAccessStatus::Denied => {
            cb(Event::Denied);
            return Ok(());
        }
        _ => {
            cb(Event::NeedsAccess);
            return Ok(());
        }
    }
    let mut icons = Icons::new();
    let mut last = read(&l, &mut icons).unwrap_or_default();
    cb(Event::List(last.clone()));

    // Prefer the push event. Desktop apps sometimes aren't allowed to subscribe;
    // then fall back to a light 2 s check.
    let (wake_tx, wake_rx) = channel::<()>();
    let pushed = l
        .NotificationChanged(&TypedEventHandler::new(move |_, _| {
            let _ = wake_tx.send(());
            Ok(())
        }))
        .is_ok();
    let _ = tx; // keep the command channel alive
    loop {
        if pushed {
            // sleep until Windows says something changed (or a Stop arrives)
            match wake_rx.recv_timeout(Duration::from_secs(60)) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            if matches!(rx.try_recv(), Ok(Cmd::Stop)) {
                return Ok(());
            }
        } else {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        if let Ok(now) = read(&l, &mut icons) {
            if now != last {
                cb(Event::List(now.clone()));
                last = now;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(n: u32, dots: &[(u32, u32)]) -> Vec<u8> {
        let mut px = vec![0u8; (n * n * 4) as usize];
        for &(x, y) in dots {
            px[((y * n + x) * 4 + 3) as usize] = 255;
        }
        px
    }

    #[test]
    fn glyph_square_trims_the_empty_margin() {
        // a 10 x 6 mark in the middle of 48 x 48: a 12 px square around it
        assert_eq!(glyph_square(&image(48, &[(19, 21), (28, 26)]), 48), Some((18, 18, 12)));
        // already edge to edge: the whole icon
        assert_eq!(glyph_square(&image(48, &[(0, 0), (47, 47)]), 48), Some((0, 0, 48)));
        // near a corner: the square stays inside the icon
        assert_eq!(glyph_square(&image(48, &[(0, 0), (3, 3)]), 48), Some((0, 0, 6)));
        assert_eq!(glyph_square(&image(48, &[]), 48), None);
    }
}
