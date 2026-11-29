//! Notifications: kept in the bell panel for the whole run, and shown for a
//! few seconds as pop-ups in the corner.

use crate::Notice;
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;
use std::time::{Duration, Instant};

const KEEP: usize = 200;
const MAX_POPUPS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info = 0,
    Good = 1,
    Warn = 2,
    Error = 3,
}

impl Level {
    /// How long a pop-up stays up.
    fn linger(self) -> Duration {
        match self {
            Level::Error => Duration::from_secs(12),
            Level::Warn => Duration::from_secs(9),
            _ => Duration::from_secs(5),
        }
    }
}

pub struct Notices {
    all: Rc<VecModel<Notice>>,
    popups: Rc<VecModel<Notice>>,
    expiry: Vec<(i32, Instant)>,
    next_id: i32,
}

impl Notices {
    pub fn new() -> Self {
        Notices { all: Rc::default(), popups: Rc::default(), expiry: Vec::new(), next_id: 1 }
    }

    pub fn all_model(&self) -> ModelRc<Notice> {
        ModelRc::from(self.all.clone())
    }

    pub fn popups_model(&self) -> ModelRc<Notice> {
        ModelRc::from(self.popups.clone())
    }

    /// Adds a notification; with `popup` it also shows in the corner.
    pub fn push(&mut self, level: Level, title: &str, body: &str, time: &str, popup: bool) {
        let n = Notice {
            id: self.next_id,
            time: time.into(),
            title: title.into(),
            body: body.into(),
            level: level as i32,
            read: false,
        };
        self.next_id += 1;
        self.all.insert(0, n.clone());
        if self.all.row_count() > KEEP {
            self.all.remove(KEEP);
        }
        if popup {
            self.popups.insert(0, n.clone());
            self.expiry.push((n.id, Instant::now() + level.linger()));
            while self.popups.row_count() > MAX_POPUPS {
                let last = self.popups.row_count() - 1;
                let id = self.popups.row_data(last).map(|p| p.id);
                self.popups.remove(last);
                self.expiry.retain(|(i, _)| Some(*i) != id);
            }
        }
    }

    /// Removes expired pop-ups. Returns true if anything changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let expired: Vec<i32> = self.expiry.iter().filter(|(_, t)| *t <= now).map(|(id, _)| *id).collect();
        for id in &expired {
            self.dismiss(*id);
        }
        !expired.is_empty()
    }

    pub fn dismiss(&mut self, id: i32) {
        self.expiry.retain(|(i, _)| *i != id);
        if let Some(pos) = self.popups.iter().position(|p| p.id == id) {
            self.popups.remove(pos);
        }
    }

    pub fn mark_all_read(&mut self) {
        for i in 0..self.all.row_count() {
            if let Some(mut n) = self.all.row_data(i) {
                if !n.read {
                    n.read = true;
                    self.all.set_row_data(i, n);
                }
            }
        }
    }

    pub fn clear(&mut self) {
        self.all.set_vec(Vec::new());
        self.popups.set_vec(Vec::new());
        self.expiry.clear();
    }

    pub fn unread(&self) -> i32 {
        self.all.iter().filter(|n| !n.read).count() as i32
    }
}

/// Local wall-clock time as `HH:MM:SS`.
pub fn clock() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    #[cfg(unix)]
    {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers are valid for the call; localtime_r is thread-safe.
        if !unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec);
        }
    }
    let s = secs % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
