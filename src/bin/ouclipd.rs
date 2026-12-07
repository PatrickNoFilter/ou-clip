fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(error) = ouclip::daemon::run() {
        eprintln!("ouclipd: {error:#}");
        std::process::exit(1);
    }
}
