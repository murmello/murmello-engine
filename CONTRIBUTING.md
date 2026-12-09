# Contributing

Contributions are welcome: a fix, a feature, a clearer sentence in the docs.

## How a change gets in

1. For anything larger than a fix, open an issue first and say what you want to change and why. It saves writing
   something that goes another way.
2. Fork the repository, make the change on a branch of your fork, and open a pull request against `main`.
3. The check must pass, and a maintainer reviews the pull request.

Every change lands through a pull request a maintainer has approved. Nobody else can push to `main`, and nothing is
merged without that approval.

## Before you push

```sh
npm ci
npm run check                                              # format, lint and type check, in seconds
(cd engine && cargo fmt --check && cargo clippy --all-targets -- -D warnings)
```

The same checks run on every push and pull request.

## How the code is kept

- **One way to format.** Biome formats and lints TypeScript, JavaScript and JSON; rustfmt and Clippy hold the Rust.
  Don't argue with the formatter; change its settings in one place if something should change.
- **The contract is the boundary.** An app reaches the engine only through the API declared in `contract/`. A new
  capability is declared there first, and the contract's version says what was added (`contract/src/version.ts`).
- **Nothing here knows an app.** The engine, its drivers and its command line build and run without any app, and read
  nothing from one.
- **Code runs on the person's computer.** Nothing here may require an account, a server of ours or a network
  connection to work, other than the agents' own providers.
- **Small, readable parts.** A file does one thing. Comments say how and why the code behaves, not who asked for it.
- **No secrets and no personal data** in code, tests, fixtures or comments. They come from configuration or the
  environment.
- **Remove what your change makes unused.** No commented-out code, no debug scripts.

## Commits

Subjects are `feat(scope): summary` or `fix(scope): summary`, imperative, at most 72 characters. The body explains why.

## License

By contributing, you agree that your contribution is licensed under the Apache License 2.0, as section 5 of the
license states.
