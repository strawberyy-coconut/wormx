fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().collect::<Vec<_>>();

    // Cargo invokes `cargo-wormx` as `cargo wormx ...`, so the first argument is
    // the subcommand name. `wormx prepare` should work without it.
    if args.get(1).is_some_and(|arg| arg == "wormx") {
        args.remove(1);
    }

    wormx_cli::run(args)
}
