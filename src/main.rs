#[tokio::main]
async fn main() -> anyhow::Result<()> {
    reca::run_reca().await
}
