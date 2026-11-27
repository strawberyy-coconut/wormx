fn main() -> anyhow::Result<()> {
    wormx_cli::run(std::env::args_os())
}
