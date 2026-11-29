//! User settings, saved as `key = value` lines in
//! `$XDG_CONFIG_HOME/easy-diagnostics/settings.conf` (or `~/.config/...`).
//! `EASYDIAG_CONFIG` points somewhere else (the screenshot tour uses it).

use std::path::PathBuf;
use std::time::Duration;

pub const DTC_PERIODS_S: [u64; 4] = [5, 15, 30, 60];
pub const BUS_MAX: [usize; 3] = [1000, 3000, 10_000];

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// 0 gauges, 1 normal, 2 advanced, 3 last used.
    pub startup_workspace: i32,
    pub last_workspace: i32,
    pub auto_info: bool,
    pub gauges_autolive: bool,
    pub dtc_watch: bool,
    pub dtc_period_index: i32,
    pub popups: bool,
    pub notify_cleared: bool,
    pub bus_max_index: i32,
    pub backend_index: i32,
    pub live_period_index: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            startup_workspace: 3,
            last_workspace: 1,
            auto_info: true,
            gauges_autolive: true,
            dtc_watch: true,
            dtc_period_index: 1,
            popups: true,
            notify_cleared: true,
            bus_max_index: 1,
            backend_index: 0,
            live_period_index: 1,
        }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("EASYDIAG_CONFIG") {
            return PathBuf::from(p);
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("easy-diagnostics").join("settings.conf")
    }

    /// Loads the settings; anything missing or unreadable keeps its default.
    pub fn load() -> Self {
        let mut s = Settings::default();
        if let Ok(text) = std::fs::read_to_string(Self::path()) {
            s.parse(&text);
        }
        s
    }

    fn parse(&mut self, text: &str) {
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let int = |range: std::ops::RangeInclusive<i32>| v.parse::<i32>().ok().filter(|n| range.contains(n));
            let flag = || match v {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
            match k {
                "startup_workspace" => self.startup_workspace = int(0..=3).unwrap_or(self.startup_workspace),
                "last_workspace" => self.last_workspace = int(0..=2).unwrap_or(self.last_workspace),
                "auto_info" => self.auto_info = flag().unwrap_or(self.auto_info),
                "gauges_autolive" => self.gauges_autolive = flag().unwrap_or(self.gauges_autolive),
                "dtc_watch" => self.dtc_watch = flag().unwrap_or(self.dtc_watch),
                "dtc_period_index" => self.dtc_period_index = int(0..=3).unwrap_or(self.dtc_period_index),
                "popups" => self.popups = flag().unwrap_or(self.popups),
                "notify_cleared" => self.notify_cleared = flag().unwrap_or(self.notify_cleared),
                "bus_max_index" => self.bus_max_index = int(0..=2).unwrap_or(self.bus_max_index),
                "backend_index" => self.backend_index = int(0..=2).unwrap_or(self.backend_index),
                "live_period_index" => self.live_period_index = int(0..=3).unwrap_or(self.live_period_index),
                _ => {}
            }
        }
    }

    fn render(&self) -> String {
        format!(
            "# easy diagnostics settings\n\
             startup_workspace = {}\nlast_workspace = {}\nauto_info = {}\ngauges_autolive = {}\n\
             dtc_watch = {}\ndtc_period_index = {}\npopups = {}\nnotify_cleared = {}\n\
             bus_max_index = {}\nbackend_index = {}\nlive_period_index = {}\n",
            self.startup_workspace,
            self.last_workspace,
            self.auto_info,
            self.gauges_autolive,
            self.dtc_watch,
            self.dtc_period_index,
            self.popups,
            self.notify_cleared,
            self.bus_max_index,
            self.backend_index,
            self.live_period_index,
        )
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.render())
    }

    /// Workspace to open at startup (0 gauges, 1 normal, 2 advanced).
    pub fn initial_workspace(&self) -> i32 {
        if self.startup_workspace == 3 {
            self.last_workspace
        } else {
            self.startup_workspace
        }
    }

    pub fn dtc_period(&self) -> Option<Duration> {
        self.dtc_watch
            .then(|| Duration::from_secs(DTC_PERIODS_S[self.dtc_period_index.clamp(0, 3) as usize]))
    }

    pub fn bus_max(&self) -> usize {
        BUS_MAX[self.bus_max_index.clamp(0, 2) as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_ignores_junk() {
        let s = Settings { startup_workspace: 0, dtc_watch: false, bus_max_index: 2, ..Default::default() };
        let mut back = Settings::default();
        back.parse(&s.render());
        assert_eq!(back, s);

        let mut t = Settings::default();
        t.parse("dtc_period_index = 9\npopups = maybe\nnonsense\nunknown = 1\nauto_info=false");
        assert_eq!(t, Settings { auto_info: false, ..Default::default() });
    }
}
