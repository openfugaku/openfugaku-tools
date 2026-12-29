use fujimod_pixel_shift::solve::command;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_none_or(|a| a != "solve") {
        eprintln!("usage: pixel-shift solve --help");
        std::process::exit(2);
    }
    if let Err(e) = command::run(args[1..].to_vec()) {
        eprintln!("pixel-shift solve: {e}");
        std::process::exit(1);
    }
}
