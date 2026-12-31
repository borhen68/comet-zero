# Helping out

The most useful thing you can do is browse with Comet Zero and
[report a site](../../issues/new/choose) that looks wrong.

## Changing code

1. Build it: see the [README](README.md#install).
2. Read [ARCHITECTURE.md](ARCHITECTURE.md). It says which crate does what and why.
3. Before you send a pull request, run

       cargo fmt --all
       cargo clippy --workspace --all-targets --no-deps -- -D warnings
       cargo test --release --workspace

The first build compiles the whole engine. Later ones only compile what changed.

## Changing the engine

`vendor/` holds the Servo crates that we changed. Mark each change with
`[Comet Zero patch]` and add a line to [vendor/README.md](vendor/README.md), so that
it can be carried over to the next version of Servo. If it is a plain bug fix, please
send it to [Servo](https://github.com/servo/servo) as well.

## Security problems

Please do not open a public issue. Use **Security → Report a vulnerability** on
GitHub instead.
