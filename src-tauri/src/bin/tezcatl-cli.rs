// A console program beside the windowed app, so terminals, hooks and agents can read its output.
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let mut out = std::io::stdout().lock();
    if let Err(e) = tezcatl_lib::cli::run(&args, &mut out) {
        eprintln!("{}", e.message);
        std::process::exit(1);
    }
}
