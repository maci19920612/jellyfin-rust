//! The launcher as its own program, so tests can start plugins through it without the server.

fn main() {
    let args = std::env::args_os().skip(1).skip_while(|a| a == jf_plugins::launch::LAUNCH_ARG);
    std::process::exit(jf_plugins::launch::launch_main_from(args));
}
