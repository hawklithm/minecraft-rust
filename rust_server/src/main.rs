#[tokio::main]
async fn main() {
    rust_server::dedicated::run_dedicated().await;
}
