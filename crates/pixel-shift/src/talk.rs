//! What the program says, and the line that shows the progress.

use std::io::{IsTerminal, Write};
use std::sync::Mutex;
use std::time::Instant;

pub struct Talk {
    out: Mutex<Box<dyn Write + Send>>,
    /// A line can be rewritten; otherwise (a log) there is a new one at every
    /// quarter.
    live: bool,
}

impl Talk {
    pub fn new(out: Box<dyn Write + Send>, live: bool) -> Self {
        Self {
            out: Mutex::new(out),
            live,
        }
    }
    pub fn stdout() -> Self {
        Self::new(Box::new(std::io::stdout()), std::io::stdout().is_terminal())
    }
    /// Without a line break. Nobody may be listening any more (a closed window
    /// or pipe): that is no reason to stop a merge.
    pub fn put(&self, text: &str) {
        let mut o = self.out.lock().unwrap_or_else(|e| e.into_inner());
        let _ = o.write_all(text.as_bytes()).and_then(|_| o.flush());
    }
    pub fn say(&self, text: impl AsRef<str>) {
        self.put(&format!("{}\n", text.as_ref()));
    }
    pub fn line<'a>(&'a self, what: String) -> Line<'a> {
        Line {
            talk: self,
            what,
            at: Mutex::new((0, 0)),
        }
    }
}

pub struct Line<'a> {
    talk: &'a Talk,
    what: String,
    /// Width of the line on the screen, quarters said.
    at: Mutex<(usize, usize)>,
}

impl Line<'_> {
    /// part: of the work that is done; left: s
    pub fn show(&self, part: f64, left: Option<f64>) {
        let left = left
            .filter(|l| *l > 0.)
            .map_or(String::new(), |l| format!("   {} left", about(l)));
        let text = format!("  {}  {:3.0} %{left}", self.what, 100. * part);
        let mut at = self.at.lock().unwrap_or_else(|e| e.into_inner());
        if self.talk.live {
            self.talk.put(&format!("\r{text:<w$}", w = at.0));
            at.0 = text.chars().count();
        } else if (4. * part) as usize > at.1 {
            at.1 = (4. * part) as usize;
            self.talk.say(text);
        }
    }
}

impl Drop for Line<'_> {
    fn drop(&mut self) {
        let w = self.at.lock().unwrap_or_else(|e| e.into_inner()).0;
        if self.talk.live && w > 0 {
            self.talk.put(&format!("\r{:w$}\r", ""));
        }
    }
}

pub fn about(s: f64) -> String {
    if s < 75. {
        format!("about {:.0} s", (5. * (s / 5.).round()).max(5.))
    } else {
        format!("about {:.0} min", s / 60.)
    }
}

/// Time left after `part` of the work, once that says something.
pub fn left(part: f64, since: Instant) -> Option<f64> {
    (part > 0.1).then(|| since.elapsed().as_secs_f64() * (1. - part) / part)
}
