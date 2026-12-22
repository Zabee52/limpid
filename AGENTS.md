# Working on limpid

limpid is a Liquid template engine in Rust. It must render the same bytes as Shopify's Ruby Liquid.

"Correct" is decided by [liquid-spec](https://github.com/Shopify/liquid-spec), run with the settings
its own adapter for Ruby Liquid uses. The design is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## The loop

1. `scripts/known-failures` prints the score. `spec/known_failures.txt` is the queue of work.
2. Take failing specs in your area, lowest complexity first: `scripts/spec -n some_spec_name` or
   `scripts/spec -n /regex/`.
3. Read the failing spec whole, starting with its `hint:`. Then read the guide it points to:
   `scripts/liquid-spec docs` lists them, `scripts/liquid-spec docs filters` prints one.
4. When the behaviour is unclear, ask the reference instead of guessing:
   ```sh
   scripts/liquid-spec tools eval spec/adapter.rb --compare <<'EOF'
   name: scratch
   template: "{{ x | plus: '0.1' }}"
   environment:
     x: "0.2"
   expected: ""
   complexity: 100
   hint: scratch
   EOF
   ```
   The reference's Ruby source is in `spec/vendor/bundle/ruby/*/bundler/gems/liquid-*/lib/liquid`
   of the main checkout.
5. Implement the general rule the spec is an instance of.
6. Run `scripts/gate`. It must pass before you commit.

## Rules

- **Never special-case a spec.** No matching on spec names, template text or expected output.
- **The reference is right.** An expectation that looks wrong is a recorded quirk. Conform to it.
  `QUIRKS.md` in the liquid-spec gem explains many of them.
- **Never edit, skip or delete a spec.** `missing_features` in `spec/adapter.rb` stays equal to the
  list in liquid-spec's `examples/liquid_ruby.rb`.
- **`spec/known_failures.txt` only shrinks.** Remove a name in the commit that makes its spec pass
  (`scripts/known-failures --prune`). A spec that starts failing is a regression: fix it.
- **One rule, one place.** How a value prints, compares, converts and iterates is decided in
  `value/`. How an error is worded and shown is decided in `error.rs`. A tag or filter that
  re-implements either is wrong even when its specs pass.
- **Never panic.** No `unwrap`, indexing or unchecked arithmetic on anything that came from a
  template or from data. No unbounded recursion. No `unsafe`.
- **Liquid's output is the default.** Behaviour Ruby Liquid does not have is opt-in through `Options`.
- **A new dependency needs a reason** in the commit message. Prefer the standard library.
- **Keep the architecture document true.** Change it in the commit that changes an extension point.

## Working in parallel

Each task runs in its own git worktree on its own branch, cut from `dev`:

```sh
git worktree add ../limpid-wt/<task> -b <task> dev
```

The worktree builds into its own `target/` and borrows the installed gems from the main checkout,
so `scripts/spec` and `scripts/gate` work there unchanged.

Stay inside the files your task owns. A change to a shared file (`value/`, `error.rs`, `render/`,
`syntax/`) should be small and additive, and your report must list it, because it is where merges
conflict. Do not edit `spec/known_failures.txt` by hand: `scripts/known-failures --prune` rewrites
it, and the merger runs it again after merging.

Commit on your branch. Do not push, and do not merge into `dev` yourself.
