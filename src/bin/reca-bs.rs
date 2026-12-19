#[tokio::main]
async fn main() {
    if let Err(error) = reca::bs::run().await {
        reca::bs::report_error(&format!("reca-bs: {error:#}"));
        std::process::exit(1);
    }
}
