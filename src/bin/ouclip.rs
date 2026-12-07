fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if let Err(error) = ouclip::cli::run() {
        eprintln!("ouclip: {error:#}");
        std::process::exit(1);
    }
}
