//! For people who don't use a terminal: started by a double click, or with
//! photos dropped on the program. Asks in plain words, writes next to the
//! photos and waits at the end, because the window closes with the program.

use crate::cli::{Options, Sets, at_home, look_through};
use crate::merge::Work;
use crate::shifts;
use crate::talk::Talk;
use crate::{files, stacks, system};
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// The paths in a line that was typed, or that a terminal wrote when something
/// was dropped into it: in quotes, or (not on Windows) with \ before blanks.
pub fn paths(line: &str, backslash: bool, home: Option<&Path>) -> Vec<PathBuf> {
    let line = line.trim();
    let whole = PathBuf::from(line);
    if line.is_empty() || whole.exists() {
        return if line.is_empty() { vec![] } else { vec![whole] };
    }
    let (mut out, mut now, mut quote, mut some) = (vec![], String::new(), None, false);
    let mut c = line.chars();
    while let Some(k) = c.next() {
        match (quote, k) {
            (Some(q), k) if k == q => quote = None,
            (Some(_), k) => now.push(k),
            (None, '\\') if backslash => now.extend(c.next()),
            (None, '"') => (quote, some) = (Some(k), true),
            (None, '\'') if backslash => (quote, some) = (Some(k), true),
            (None, k) if k.is_whitespace() => {
                if some || !now.is_empty() {
                    out.push(PathBuf::from(std::mem::take(&mut now)));
                    some = false;
                }
            }
            (None, k) => now.push(k),
        }
    }
    if some || !now.is_empty() {
        out.push(PathBuf::from(now));
    }
    out.into_iter().map(|p| at_home(p, home)).collect()
}

/// Next to the photos, unless they lie on a camera's card or in a folder where
/// nothing can be written: then with the user's pictures.
pub fn next_to(what: &[PathBuf], home: Option<&Path>, talk: &Talk) -> PathBuf {
    let first = &what[0];
    let folder = std::path::absolute(if first.is_dir() {
        first
    } else {
        first.parent().unwrap_or(first)
    })
    .unwrap_or_default();
    let to = folder.join("Pixel Shift");
    let why = if files::on_a_card(&folder) {
        "The photos are on a card, and nothing is written there."
    } else if !files::writable(&to) {
        "Nothing can be written next to the photos."
    } else {
        return to;
    };
    let other = system::pictures(home);
    talk.say(format!("{why} The pictures go to {}", other.display()));
    other
}

type Finish<'a> = &'a dyn Fn(&Options, &Sets, &Talk) -> bool;

/// Merges what was chosen.
pub fn merge(o: &Options, sets: &Sets, talk: &Talk) -> bool {
    let w = Work {
        out: o.out.clone().unwrap(),
        jpeg: o.jpeg,
        keep_raws: o.keep_raws,
        threads: o.threads,
        log: o.log.clone(),
        talk,
        solver: &|j, say| j.run(say),
        stacker: &stacks::put_together,
        free_space: &system::free_space,
        free_memory: &system::free_memory,
    };
    match sets.stacks(o.stack) {
        Ok(stacks) => {
            let chosen = sets.chosen(o.partial);
            w.costs(&chosen, &stacks);
            w.work(&chosen, &stacks)
        }
        Err(e) => {
            talk.say(e.0);
            false
        }
    }
}

/// The whole conversation. The exit code.
pub fn window(mut o: Options, input: &mut dyn BufRead, talk: &Talk, finish: Finish) -> i32 {
    // None: nobody is there to answer
    let mut ask = |question: &str| -> Option<String> {
        talk.put(question);
        let mut line = String::new();
        input
            .read_line(&mut line)
            .ok()
            .filter(|n| *n > 0)
            .map(|_| line.trim().to_string())
    };
    talk.say(
        "Pixel Shift: makes one picture with twice the width and height from a set of pixel-shift \
         photos of the X-T4.\nYour photos stay as they are, and nothing leaves this computer.\n",
    );
    let given = !o.what.is_empty();
    let mut sets = loop {
        if o.what.is_empty() {
            let Some(line) = ask(
                "Which photos? Drag the folder with the RAF files (or the card) into this window, \
                 then press Enter.\nTo end the program, just press Enter.\n> ",
            ) else {
                return 1;
            };
            if line.is_empty() {
                return 0;
            }
            o.what = paths(&line, !cfg!(windows), o.home.as_deref());
        }
        match files::photos(&o.what) {
            Ok(list) => {
                talk.say(format!("\nLooking for sets in {} photos ...", list.len()));
                let sets = look_through(&list, talk, &shifts::look);
                sets.show(talk, true);
                if !sets.found.is_empty() || sets.missed.iter().any(|m| m.usable.is_some()) || given
                {
                    break sets;
                }
            }
            Err(e) => {
                talk.say(e.0);
                if given {
                    ask("\nPress Enter to close this window.");
                    return 1;
                }
            }
        }
        talk.say("");
        o.what.clear();
    };
    let yes =
        |a: Option<String>| a.is_some_and(|a| ["y", "yes"].contains(&a.to_lowercase().as_str()));
    let usable = sets.missed.iter().filter(|m| m.usable.is_some()).count();
    if usable > 0 && !o.partial {
        o.partial = yes(ask(&format!(
            "\n{} not complete, but {} photos go together. Merge {} anyway? The picture gets less \
             detail and more noise. (y/n) ",
            if usable == 1 {
                "One set is"
            } else {
                "Some sets are"
            },
            if usable == 1 {
                "enough of its"
            } else {
                "enough of their"
            },
            if usable == 1 { "it" } else { "them" }
        )));
    }
    match sets.stacks(o.stack) {
        Ok(stacks) => Sets::show_stacks(talk, o.stack, &stacks),
        Err(e) => {
            talk.say(e.0);
            o.stack = None;
        }
    }
    if o.stack.is_none() {
        for s in std::mem::take(&mut sets.seen.maybe) {
            let question = format!(
                "\n{} could be a focus stack: {}. Is it one? Then one more picture is made of \
                 them, sharp everywhere. (y/n) ",
                s.span(),
                s.kind()
            );
            if yes(ask(&question)) {
                sets.seen.stacks.push(s);
            }
        }
    }
    let mut good = false;
    if !sets.chosen(o.partial).is_empty() {
        if !o.jpeg {
            o.jpeg = yes(ask("\nThe pictures are DNG files, for Lightroom, Capture \
                              One and the like. Also make JPEGs for a quick look? \
                              (y/n) "));
        }
        let out = o
            .out
            .take()
            .unwrap_or_else(|| next_to(&o.what, o.home.as_deref(), talk));
        match files::check_folder(&out) {
            Err(e) => talk.say(e.0),
            Ok(()) => {
                files::sweep(&out);
                o.out = Some(out);
                talk.say(
                    "\nThis takes a few minutes per set. You can go on working; closing this \
                     window stops it.",
                );
                good = finish(&o, &sets, talk);
            }
        }
    }
    talk.say(if good {
        "\nDone."
    } else {
        "\nNo new picture was made, or not all of them: see above."
    });
    ask("Press Enter to close this window.");
    !good as i32
}
