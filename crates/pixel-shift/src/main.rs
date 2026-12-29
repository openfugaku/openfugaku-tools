use fujimod_multishot::unfinished;
use fujimod_pixel_shift::cli::{self, HELP, Options};
use fujimod_pixel_shift::solve::command;
use fujimod_pixel_shift::talk::Talk;
use fujimod_pixel_shift::{ask, system};
use std::io::Write;

fn main() {
    // Ctrl-C, the end of the session, a closed window: whatever is being
    // written goes.
    let _ = ctrlc::set_handler(|| {
        unfinished::remove_all();
        // eprintln! panics when the window is gone, and the program would go on
        let _ = writeln!(
            std::io::stderr(),
            "\nStopped. Finished pictures stay, nothing unfinished is left."
        );
        std::process::exit(130);
    });
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == "solve") {
        let args = args[1..].iter().map(|a| a.to_string_lossy().into_owned());
        if let Err(e) = command::run(args.collect()) {
            eprintln!("pixel-shift solve: {e}");
            std::process::exit(1);
        }
        return;
    }
    // Someone who writes options isn't asked questions, even when the program
    // got a window of its own.
    let options = args.iter().any(|a| a.to_string_lossy().starts_with('-'));
    let talk = Talk::stdout();
    let o = match Options::read(args.into_iter(), std::env::home_dir()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if o.help {
        talk.say(HELP);
        return;
    }
    // Errors in the program itself are told in one line where they are caught.
    std::panic::set_hook(Box::new(|e| eprintln!("\n  ({e})")));
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(o.threads)
        .build_global();
    system::step_back();
    let code = if o.what.is_empty() || o.window || (system::own_window() && !options) {
        ask::window(o, &mut std::io::stdin().lock(), &talk, &ask::merge)
    } else {
        cli::run(&o, &talk)
    };
    std::process::exit(code);
}
