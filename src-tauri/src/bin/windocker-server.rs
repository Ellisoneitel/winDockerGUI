#[tokio::main]
async fn main() {
    if let Err(error) = windocker_gui_lib::control::run().await {
        eprintln!("WinDocker server could not start: {error}");
        std::process::exit(1);
    }
}
