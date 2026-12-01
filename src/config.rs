//! Settings, stored as a tiny `islo.ini` next to Islo.exe (portable: nothing is
//! written to C: unless the folder isn't writable, then %APPDATA%\Islo is used).

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

impl Edge {
    pub fn index(self) -> i32 {
        match self {
            Edge::Top => 0,
            Edge::Bottom => 1,
            Edge::Left => 2,
            Edge::Right => 3,
        }
    }
    pub fn from_index(i: i32) -> Edge {
        match i {
            1 => Edge::Bottom,
            2 => Edge::Left,
            3 => Edge::Right,
            _ => Edge::Top,
        }
    }
    pub fn vertical(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    // appearance
    pub width: f32, // compact width at rest, 160..300 logical px
    pub edge: Edge,
    pub edge_pos: f32,   // 0..1 along the edge (0.5 = centered)
    pub side_style: i32, // 0 icon tab, 1 thin sliver, 2 full vertical pill
    pub hover_expand: bool,
    pub hover_delay: u32, // ms, 100..1000
    pub theme: i32,       // mode, island + settings window: 0 follow Windows, 1 light, 2 dark
    pub reduce_motion: bool,
    pub show_on: i32, // 0 main display, 1 all displays, 2 display with the pointer
    pub monitor: i32, // 0 = primary, n = n-th display (used with show_on = 0)
    // at-a-glance info
    pub pill_glance: bool, // idle pill: featured feature left, date + battery right
    pub header_date: bool, // expanded header: date beside the battery
    pub featured: i32,     // left of the idle pill: 0 none, 1 media, 2 timer, 3 pet, 4 focus
    // modules
    pub media: bool,
    pub lyrics: bool,
    pub lyric_lines: i32, // 1..10
    pub hud: bool,        // volume + brightness
    pub hide_flyout: bool,
    pub battery: bool,
    pub shelf: bool,
    pub notifications: bool,
    pub timer: bool,
    pub privacy: bool, // mic / camera / screen recording indicators
    pub focus: bool,
    pub pet: bool,
    pub pet_name: String,
    pub pet_nearby: bool,
    pub pet_peek: bool,  // peek around the island while it's quiet
    pub pet_track: bool, // eyes follow the pointer
    pub pet_skin: i32,   // preset look in pet::SKINS (0 = Classic), -1 = custom colors
    pub pet_body: u32,   // 0xRRGGBB, any color
    pub pet_eyes: u32,   // 0xRRGGBB, any color
    pub pet_size: i32,   // peeking Mochi: 0 small, 1 medium, 2 large
    pub pet_moves: i32,  // 0 peek, 1 walk around the island, 2 both
    pub pet_often: i32,  // 0 rarely, 1 sometimes, 2 often
    pub pet_share_name: bool, // put the user's first name in the Bluetooth beacon
    pub pet_fed: u64,         // unix seconds, 0 = never
    // full screen & power
    pub hide_fullscreen: bool,
    pub saver_pause: bool,
    // updates
    pub update_check: bool, // look for a new version on GitHub once a day
    // 0.3.12
    pub clock: i32,         // right side of the quiet pill and the open header: 0 clock, 1 clock + date, 2 date
    pub keep_open: bool,    // pinned: the island stays expanded until unpinned
    pub soft_shadow: bool,  // a soft shadow under the island
    pub media_rest: bool,   // back to the quiet pill 5 s after the music pauses
    pub lyric_align: i32,   // 0 left, 1 center, 2 right
    pub pet_touch: bool,    // Mochi can be petted and carried
    pub games: bool,        // the tic-tac-toe tab
    pub games_online: bool, // play friends through the relay with a room code
    pub game_level: i32,    // 0 easy, 1 medium, 2 hard
    // taskbar mode
    pub taskbar: bool,    // sit inside the taskbar (top or bottom) instead of next to it
    pub taskbar_al: i32,  // taskbar alignment to restore when leaving taskbar mode, -1 = untouched
    pub taskbar_back_edge: Edge, // where the island was before taskbar mode
    pub taskbar_back_pos: f32,
    pub art_tint: bool,   // tint the waveform and controls with the album art's color (off: white)
    // look (1.0)
    pub island_style: i32, // 0 notch (joined to the edge), 1 dynamic pill (floats just off it)
    pub glass_tint: u32,   // Liquid Glass tint, 0xRRGGBB (white = clear)
    pub glass_live: bool,  // Liquid Glass bends the screen behind it (off: still glass)
    // look (1.2)
    pub look: i32,          // 0 Classic, 1 Liquid Glass, 2 Soft Bento
    pub accent: i32,        // Soft Bento accent: 0 indigo, 1 rose
    pub glass_frost: i32,   // Liquid Glass blur, 0..100 %
    pub glass_window: bool, // Liquid Glass dresses the Settings window too
    pub glass_saver: bool,  // battery saver switches Liquid Glass to Still
    pub glass_gpu: bool,    // Liquid Glass drawn on the graphics card (and Settings bends too); snow needs it
    // snow (1.3)
    pub snow: bool,         // flakes fall over the desktop and settle in drifts
    pub snow_amount: i32,   // 0 light, 1 snowy, 2 blizzard
    pub snow_wind: i32,     // 0 still, 1 breeze, 2 gusty
    pub snow_speed: i32,    // how fast flakes fall: 0 slow, 1 normal, 2 fast
    pub snow_taskbar: bool, // drifts on the taskbar
    pub snow_windows: bool, // drifts on the tops of windows
    pub snow_icons: bool,   // drifts on desktop icons
    pub snow_sweep: bool,   // the pointer brushes drifts away and pushes flakes aside
    pub snow_intro: bool,   // the island has told you about snow once
    pub tour_seen: String,  // the last version whose "What's new" tour you've had
    pub snow_where: i32,    // 0 in front of windows, 1 on the desktop only (behind apps)
    pub snow_fullscreen: bool, // full-screen and borderless programs cover the snow
    pub snow_focus: bool,      // no flakes in front of the window you're using
    pub snow_max_clear: bool,  // ... a maximized one too (off: snow falls in front of it)
    // Mochi's wardrobe (1.3)
    pub pet_hat: i32,        // 0 none, 1 beanie, 2 earmuffs
    pub pet_neck: i32,       // 0 none, 1 scarf
    pub pet_coat: i32,       // 0 none, 1 puffer jacket, 2 knit sweater
    pub pet_feet: i32,       // 0 none, 1 snow boots
    pub pet_hat_color: u32,  // 0xRRGGBB
    pub pet_neck_color: u32,
    pub pet_coat_color: u32,
    pub pet_feet_color: u32,
    pub pet_dress_snow: bool, // wear the outfit only while it snows (off: always)
    pub pet_walk: bool,       // walk the taskbar's snow drift now and then
    pub pet_walk_often: i32,  // 0 rarely, 1 sometimes, 2 often
    // winter decorations on the taskbar (Settings › Snow › Decorations)
    pub decor: bool,          // decorate the taskbar
    pub decor_items: String,  // what stands where: "tree@0.070,gifts@0.110,lights" (see decor.rs)
    pub decor_when: i32,      // 0 while it snows, 1 in December, 2 always
    pub decor_size: i32,      // 0 small, 1 medium, 2 large
    pub decor_twinkle: bool,  // the lights twinkle (off: they glow steadily)
    pub decor_mochi: bool,    // Mochi stops at them on its walks and hops the gifts
}

impl Default for Config {
    fn default() -> Self {
        Config {
            width: 200.0,
            edge: Edge::Top,
            edge_pos: 0.5,
            side_style: 0,
            hover_expand: true,
            hover_delay: 300,
            theme: 0,
            reduce_motion: false,
            show_on: 0,
            monitor: 0,
            pill_glance: true,
            header_date: true,
            featured: 3,
            media: true,
            lyrics: true,
            lyric_lines: 3,
            hud: true,
            hide_flyout: true,
            battery: true,
            shelf: true,
            notifications: true,
            timer: true,
            privacy: true,
            focus: true,
            pet: true,
            pet_name: "Mochi".into(),
            pet_nearby: true,
            pet_peek: true,
            pet_track: true,
            pet_skin: 0,
            pet_body: 0x000000,
            pet_eyes: 0xd3b63b,
            pet_size: 1,
            pet_moves: 2,
            pet_often: 1,
            pet_share_name: false,
            pet_fed: 0,
            hide_fullscreen: true,
            saver_pause: true,
            update_check: true,
            clock: 1,
            keep_open: false,
            soft_shadow: true,
            media_rest: true,
            lyric_align: 0,
            pet_touch: true,
            games: true,
            games_online: true,
            game_level: 1,
            taskbar: false,
            taskbar_al: -1,
            taskbar_back_edge: Edge::Top,
            taskbar_back_pos: 0.5,
            art_tint: true,
            island_style: 0,
            glass_tint: 0xffffff,
            glass_live: true,
            look: 0,
            accent: 0,
            glass_frost: 40,
            glass_window: true,
            glass_saver: true,
            glass_gpu: true,
            snow: false,
            snow_amount: 1,
            snow_wind: 1,
            snow_speed: 1,
            snow_taskbar: true,
            snow_windows: true,
            snow_icons: true,
            snow_sweep: true,
            snow_intro: false,
            tour_seen: String::new(),
            snow_where: 0,
            snow_fullscreen: true,
            snow_focus: true,
            snow_max_clear: false,
            decor: true,
            decor_items: crate::decor::DEFAULT_ITEMS.into(),
            decor_when: 0,
            decor_size: 0,
            decor_twinkle: true,
            decor_mochi: true,
            pet_hat: 1,
            pet_neck: 1,
            pet_coat: 1,
            pet_feet: 1,
            pet_hat_color: 0xfc90bc,
            pet_neck_color: 0x71bfff,
            pet_coat_color: 0xf99f55,
            pet_feet_color: 0x6fd087,
            pet_dress_snow: true,
            pet_walk: true,
            pet_walk_often: 1,
        }
    }
}

impl Config {
    fn path() -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let probe = dir.join(".islo-write-test");
                if std::fs::write(&probe, b"").is_ok() {
                    let _ = std::fs::remove_file(&probe);
                    return dir.join("islo.ini");
                }
            }
        }
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let dir = base.join("Islo");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("islo.ini")
    }

    pub fn load() -> Config {
        match std::fs::read_to_string(Self::path()) {
            Ok(text) => Self::parse(&text),
            Err(_) => Config::default(),
        }
    }

    /// islo.ini's text into a config (missing or bad lines keep their defaults).
    fn parse(text: &str) -> Config {
        let mut c = Config::default();
        let mut has_colors = false;
        let hex = |v: &str, d: u32| u32::from_str_radix(v.trim_start_matches('#'), 16).map_or(d, |c| c & 0xff_ffff);
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let b = v == "1" || v.eq_ignore_ascii_case("true");
            let f = |d: f32| v.parse::<f32>().unwrap_or(d);
            let i = |d: i32| v.parse::<i32>().unwrap_or(d);
            match k {
                "width" => c.width = f(200.0).clamp(160.0, 300.0),
                "edge" => c.edge = Edge::from_index(i(0)),
                "edge_pos" => c.edge_pos = f(0.5).clamp(0.0, 1.0),
                "side_style" => c.side_style = i(0).clamp(0, 2),
                "hover_expand" => c.hover_expand = b,
                "hover_delay" => c.hover_delay = i(300).clamp(100, 1000) as u32,
                "theme" => {
                    // before 1.2, Liquid Glass was theme 3
                    if i(0) == 3 {
                        c.look = 1;
                        c.theme = 0;
                    } else {
                        c.theme = i(0).clamp(0, 2);
                    }
                }
                "reduce_motion" => c.reduce_motion = b,
                "show_on" => c.show_on = i(0).clamp(0, 2),
                "monitor" => c.monitor = i(0).max(0),
                "pill_glance" => c.pill_glance = b,
                "header_date" => c.header_date = b,
                "featured" => c.featured = i(3).clamp(0, 4),
                "media" => c.media = b,
                "lyrics" => c.lyrics = b,
                "lyric_lines" => c.lyric_lines = i(3).clamp(1, 10),
                "hud" => c.hud = b,
                "hide_flyout" => c.hide_flyout = b,
                "battery" => c.battery = b,
                "shelf" => c.shelf = b,
                "notifications" => c.notifications = b,
                "timer" => c.timer = b,
                "privacy" => c.privacy = b,
                "focus" => c.focus = b,
                "pet" => c.pet = b,
                "pet_name" => c.pet_name = v.chars().filter(|c| !c.is_control()).take(24).collect(),
                "pet_nearby" => c.pet_nearby = b,
                "pet_peek" => c.pet_peek = b,
                "pet_track" => c.pet_track = b,
                "pet_skin" => c.pet_skin = i(0).clamp(-1, crate::pet::SKINS.len() as i32 - 1),
                "pet_body" => {
                    c.pet_body = hex(v, 0x000000);
                    has_colors = true;
                }
                "pet_eyes" => c.pet_eyes = hex(v, 0xd3b63b),
                "pet_size" => c.pet_size = i(1).clamp(0, 2),
                "pet_moves" => c.pet_moves = i(2).clamp(0, 2),
                "pet_often" => c.pet_often = i(1).clamp(0, 2),
                "pet_share_name" => c.pet_share_name = b,
                "pet_fed" => c.pet_fed = v.parse().unwrap_or(0),
                "hide_fullscreen" => c.hide_fullscreen = b,
                "saver_pause" => c.saver_pause = b,
                "update_check" => c.update_check = b,
                "clock" => c.clock = i(1).clamp(0, 2),
                "keep_open" => c.keep_open = b,
                "soft_shadow" => c.soft_shadow = b,
                "media_rest" => c.media_rest = b,
                "lyric_align" => c.lyric_align = i(0).clamp(0, 2),
                "pet_touch" => c.pet_touch = b,
                "games" => c.games = b,
                "games_online" => c.games_online = b,
                "game_level" => c.game_level = i(1).clamp(0, 2),
                "taskbar" => c.taskbar = b,
                "taskbar_al" => c.taskbar_al = i(-1).clamp(-1, 1),
                "taskbar_back_edge" => c.taskbar_back_edge = Edge::from_index(i(0)),
                "taskbar_back_pos" => c.taskbar_back_pos = f(0.5).clamp(0.0, 1.0),
                "art_tint" => c.art_tint = b,
                "island_style" => c.island_style = i(0).clamp(0, 1),
                "glass_tint" => c.glass_tint = hex(v, 0xffffff),
                "glass_live" => c.glass_live = b,
                "look" => c.look = i(0).clamp(0, 2),
                "accent" => c.accent = i(0).clamp(0, 1),
                "glass_frost" => c.glass_frost = i(40).clamp(0, 100),
                "glass_window" => c.glass_window = b,
                "glass_saver" => c.glass_saver = b,
                "glass_gpu" => c.glass_gpu = b,
                "snow" => c.snow = b,
                "snow_amount" => c.snow_amount = i(1).clamp(0, 2),
                "snow_wind" => c.snow_wind = i(1).clamp(0, 2),
                "snow_speed" => c.snow_speed = i(1).clamp(0, 2),
                "snow_taskbar" => c.snow_taskbar = b,
                "snow_windows" => c.snow_windows = b,
                "snow_icons" => c.snow_icons = b,
                "snow_sweep" => c.snow_sweep = b,
                "snow_intro" => c.snow_intro = b,
                "tour_seen" => c.tour_seen = v.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').take(16).collect(),
                "snow_where" => c.snow_where = i(0).clamp(0, 1),
                "snow_fullscreen" => c.snow_fullscreen = b,
                "snow_focus" => c.snow_focus = b,
                "snow_max_clear" => c.snow_max_clear = b,
                "decor" => c.decor = b,
                "decor_items" => c.decor_items = crate::decor::clean(v),
                "decor_when" => c.decor_when = i(0).clamp(0, 2),
                "decor_size" => c.decor_size = i(0).clamp(0, 2),
                "decor_twinkle" => c.decor_twinkle = b,
                "decor_mochi" => c.decor_mochi = b,
                "pet_hat" => c.pet_hat = i(1).clamp(0, 2),
                "pet_neck" => c.pet_neck = i(1).clamp(0, 1),
                "pet_coat" => c.pet_coat = i(1).clamp(0, 2),
                "pet_feet" => c.pet_feet = i(1).clamp(0, 1),
                "pet_hat_color" => c.pet_hat_color = hex(v, 0xfc90bc),
                "pet_neck_color" => c.pet_neck_color = hex(v, 0x71bfff),
                "pet_coat_color" => c.pet_coat_color = hex(v, 0xf99f55),
                "pet_feet_color" => c.pet_feet_color = hex(v, 0x6fd087),
                "pet_dress_snow" => c.pet_dress_snow = b,
                "pet_walk" => c.pet_walk = b,
                "pet_walk_often" => c.pet_walk_often = i(1).clamp(0, 2),
                _ => {}
            }
        }
        if c.pet_name.trim().is_empty() {
            c.pet_name = "Mochi".into();
        }
        // an islo.ini from before custom colors: take the preset's
        if !has_colors {
            let (_, body, eyes) = crate::pet::SKINS[c.pet_skin.max(0) as usize];
            (c.pet_body, c.pet_eyes) = (body, eyes);
        }
        c
    }

    /// Write islo.ini, ignoring errors (for the island's own small changes).
    pub fn save(&self) {
        let _ = self.try_save();
    }

    /// Write islo.ini and read it back, so Settings can tell whether it really
    /// stuck. Goes through islo.ini.tmp and a rename, so a crash or a full disk
    /// mid-write never leaves half a file.
    pub fn try_save(&self) -> Result<PathBuf, String> {
        let b = |v: bool| if v { 1 } else { 0 };
        let text = format!(
            "# Islo settings\n\
             width={}\nedge={}\nedge_pos={:.3}\nside_style={}\nhover_expand={}\nhover_delay={}\ntheme={}\n\
             reduce_motion={}\nshow_on={}\nmonitor={}\npill_glance={}\nheader_date={}\nfeatured={}\n\
             media={}\nlyrics={}\nlyric_lines={}\nhud={}\nhide_flyout={}\nbattery={}\nshelf={}\nnotifications={}\n\
             timer={}\nprivacy={}\nfocus={}\npet={}\npet_name={}\npet_nearby={}\npet_peek={}\npet_track={}\npet_skin={}\npet_body=#{:06x}\npet_eyes=#{:06x}\npet_size={}\npet_moves={}\npet_often={}\npet_share_name={}\npet_fed={}\nhide_fullscreen={}\nsaver_pause={}\nupdate_check={}\n",
            self.width.round(),
            self.edge.index(),
            self.edge_pos,
            self.side_style,
            b(self.hover_expand),
            self.hover_delay,
            self.theme,
            b(self.reduce_motion),
            self.show_on,
            self.monitor,
            b(self.pill_glance),
            b(self.header_date),
            self.featured,
            b(self.media),
            b(self.lyrics),
            self.lyric_lines,
            b(self.hud),
            b(self.hide_flyout),
            b(self.battery),
            b(self.shelf),
            b(self.notifications),
            b(self.timer),
            b(self.privacy),
            b(self.focus),
            b(self.pet),
            self.pet_name,
            b(self.pet_nearby),
            b(self.pet_peek),
            b(self.pet_track),
            self.pet_skin,
            self.pet_body,
            self.pet_eyes,
            self.pet_size,
            self.pet_moves,
            self.pet_often,
            b(self.pet_share_name),
            self.pet_fed,
            b(self.hide_fullscreen),
            b(self.saver_pause),
            b(self.update_check),
        );
        let text = text
            + &format!(
                "clock={}\nkeep_open={}\nsoft_shadow={}\nmedia_rest={}\nlyric_align={}\npet_touch={}\ngames={}\ngames_online={}\ngame_level={}\ntaskbar={}\ntaskbar_al={}\ntaskbar_back_edge={}\ntaskbar_back_pos={:.3}\nart_tint={}\nisland_style={}\nglass_tint=#{:06x}\nglass_live={}\nlook={}\naccent={}\nglass_frost={}\nglass_window={}\nglass_saver={}\nglass_gpu={}\nsnow={}\nsnow_amount={}\nsnow_wind={}\nsnow_taskbar={}\nsnow_windows={}\nsnow_icons={}\nsnow_sweep={}\nsnow_intro={}\nsnow_where={}\nsnow_fullscreen={}\npet_hat={}\npet_neck={}\npet_coat={}\npet_feet={}\npet_hat_color=#{:06x}\npet_neck_color=#{:06x}\npet_coat_color=#{:06x}\npet_feet_color=#{:06x}\npet_dress_snow={}\npet_walk={}\npet_walk_often={}\nsnow_speed={}\nsnow_focus={}\nsnow_max_clear={}\ndecor={}\ndecor_items={}\ndecor_when={}\ndecor_size={}\ndecor_twinkle={}\ndecor_mochi={}\ntour_seen={}\n",
                self.clock,
                b(self.keep_open),
                b(self.soft_shadow),
                b(self.media_rest),
                self.lyric_align,
                b(self.pet_touch),
                b(self.games),
                b(self.games_online),
                self.game_level,
                b(self.taskbar),
                self.taskbar_al,
                self.taskbar_back_edge.index(),
                self.taskbar_back_pos,
                b(self.art_tint),
                self.island_style,
                self.glass_tint,
                b(self.glass_live),
                self.look,
                self.accent,
                self.glass_frost,
                b(self.glass_window),
                b(self.glass_saver),
                b(self.glass_gpu),
                b(self.snow),
                self.snow_amount,
                self.snow_wind,
                b(self.snow_taskbar),
                b(self.snow_windows),
                b(self.snow_icons),
                b(self.snow_sweep),
                b(self.snow_intro),
                self.snow_where,
                b(self.snow_fullscreen),
                self.pet_hat,
                self.pet_neck,
                self.pet_coat,
                self.pet_feet,
                self.pet_hat_color,
                self.pet_neck_color,
                self.pet_coat_color,
                self.pet_feet_color,
                b(self.pet_dress_snow),
                b(self.pet_walk),
                self.pet_walk_often,
                self.snow_speed,
                b(self.snow_focus),
                b(self.snow_max_clear),
                b(self.decor),
                self.decor_items,
                self.decor_when,
                self.decor_size,
                b(self.decor_twinkle),
                b(self.decor_mochi),
                self.tour_seen,
            );
        let path = Self::path();
        let tmp = path.with_extension("ini.tmp");
        let fail = |e: std::io::Error| format!("Couldn't save to {}: {e}", path.display());
        std::fs::write(&tmp, &text).map_err(fail)?;
        if std::fs::rename(&tmp, &path).is_err() {
            // rename can fail while another program holds islo.ini open: write in place
            let _ = std::fs::remove_file(&tmp);
            std::fs::write(&path, &text).map_err(fail)?;
        }
        match std::fs::read_to_string(&path) {
            Ok(back) if back == text => Ok(path),
            Ok(_) => Err(format!("{} changed while saving. Try again.", path.display())),
            Err(e) => Err(fail(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every setting differs from the default, so a field that save() or load()
    /// forgets shows up as a mismatch.
    fn all_changed() -> Config {
        Config {
            width: 250.0,
            edge: Edge::Bottom,
            edge_pos: 0.25,
            side_style: 2,
            hover_expand: false,
            hover_delay: 650,
            theme: 2,
            reduce_motion: true,
            show_on: 2,
            monitor: 1,
            pill_glance: false,
            header_date: false,
            featured: 4,
            media: false,
            lyrics: false,
            lyric_lines: 7,
            hud: false,
            hide_flyout: false,
            battery: false,
            shelf: false,
            notifications: false,
            timer: false,
            privacy: false,
            focus: false,
            pet: false,
            pet_name: "Bean".into(),
            pet_nearby: false,
            pet_peek: false,
            pet_track: false,
            pet_skin: -1,
            pet_body: 0x123456,
            pet_eyes: 0xabcdef,
            pet_size: 2,
            pet_moves: 0,
            pet_often: 2,
            pet_share_name: true,
            pet_fed: 1_700_000_000,
            hide_fullscreen: false,
            saver_pause: false,
            update_check: false,
            clock: 2,
            keep_open: true,
            soft_shadow: false,
            media_rest: false,
            lyric_align: 2,
            pet_touch: false,
            games: false,
            games_online: false,
            game_level: 0,
            taskbar: true,
            taskbar_al: 0,
            taskbar_back_edge: Edge::Left,
            taskbar_back_pos: 0.75,
            art_tint: false,
            island_style: 1,
            glass_tint: 0x1482ff,
            glass_live: false,
            look: 2,
            accent: 1,
            glass_frost: 75,
            glass_window: false,
            glass_saver: false,
            glass_gpu: false,
            snow: true,
            snow_amount: 2,
            snow_wind: 2,
            snow_speed: 0,
            snow_taskbar: false,
            snow_windows: false,
            snow_icons: false,
            snow_sweep: false,
            snow_intro: true,
            tour_seen: "1.3".into(),
            snow_where: 1,
            snow_fullscreen: false,
            snow_focus: false,
            snow_max_clear: true,
            pet_hat: 2,
            pet_neck: 0,
            pet_coat: 2,
            pet_feet: 0,
            pet_hat_color: 0x123456,
            pet_neck_color: 0x234567,
            pet_coat_color: 0x345678,
            pet_feet_color: 0x456789,
            pet_dress_snow: false,
            pet_walk: false,
            pet_walk_often: 2,
            decor: false,
            decor_items: "snowman@0.500,cane@0.540".into(),
            decor_when: 2,
            decor_size: 1,
            decor_twinkle: false,
            decor_mochi: false,
        }
    }

    #[test]
    fn every_setting_survives_save_and_load() {
        let c = all_changed();
        assert_ne!(c, Config::default());
        let path = c.try_save().expect("save");
        assert!(!path.with_extension("ini.tmp").exists(), "temp file left behind");
        assert_eq!(Config::load(), c);
        // and back to the defaults (every bool flips the other way)
        let d = Config::default();
        d.try_save().expect("save defaults");
        let back = Config::load();
        assert_eq!(back, d);
        let _ = std::fs::remove_file(path);
    }

    /// An islo.ini from 1.1 with Liquid Glass picked (theme=3, no look=) keeps it.
    #[test]
    fn old_liquid_glass_theme_carries_over() {
        let c = Config::parse("# Islo settings\nwidth=220\ntheme=3\nglass_live=1\n");
        assert_eq!((c.look, c.theme, c.width), (1, 0, 220.0));
        let c = Config::parse("theme=2\nlook=2\n");
        assert_eq!((c.look, c.theme), (2, 2));
    }
}
