# Extension compatibility

zdeck 1.0 promises that an extension written for 1.0 keeps working on every later 1.x release. This page says what that promise covers, how to upgrade extensions, and which interface changes are safe inside 1.x. The test file `crates/zdeck-providers/tests/contract_v1.rs` checks every rule on this page.

In short:

- **Source files (`.mr`) are the stable format.** A source that compiles and passes its tests on 1.0 compiles and behaves the same on every 1.x host.
- **Compiled files (`.mrb`) are tied to one interface.** zdeck loads a `.mrb` only when the interface it was compiled against matches the host's interface. A mismatched file is rejected when zdeck loads it, with an error that names the problem. It never runs with the wrong types.
- **Widgets and diagnostic parsers are source only.** zdeck has no compiled format for them.

## Extension kinds

An extension is a Morrow file that zdeck runs in a sandbox. Each kind imports its own interface module named `zdeck`. The interface lists the types an extension can use, the functions it must export, and the host functions it may call.

| Kind | Export it must define | Interface source | Host functions |
| --- | --- | --- | --- |
| Completer and task provider | `complete(ctx: zdeck.Context) -> List<zdeck.Candidate>` | `crates/zdeck-providers/zdeck.mr` | `git_branches`, `git_remotes`, `env`, `read_project_file`, `ssh_hosts` |
| Status widget | `status(ctx: zdeck.StatusContext) -> zdeck.Segment` | `crates/zdeck-providers/status.mr` | none |
| Diagnostic parser | `diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic>` | `crates/zdeck-providers/diagnostics.mr` | none |

Completers can also declare these optional constants: `COMMANDS` (which commands route to the plugin), `READS` (project files it may read), and `TASK_PREFIX` (opts into the `Alt-T` task picker). Diagnostic parsers can declare `COMMANDS`. See [plugins.md](plugins.md) and [registry.md](registry.md) for how to write each kind.

The host also enforces fixed limits, such as fuel (instruction budget), memory, the number of candidates, and the length of widget text. Those limits are part of the contract too, because lowering one can make a working extension trap.

## Upgrade directions

The fixtures in `crates/zdeck-providers/tests/fixtures/v1` cover each direction. "0.4" is the first frozen completer interface. Its `Candidate` had no `script` field and it had no `TASK_PREFIX`.

| You have | You run it on | Result | What to do |
| --- | --- | --- | --- |
| 0.4 source | 1.0 host | Works unchanged | Nothing |
| 1.0 source | 1.x host | Works unchanged | Nothing |
| 1.0 source using 1.0 features | 0.4 host | Fails to compile | Not supported. Keep 1.0 sources on a 1.0 or newer host |
| 0.4 `.mrb` | 1.0 host | Rejected at load with a contract error that names `complete` | Recompile from source |
| 1.0 `.mrb` | 1.x host with the same interface and Morrow bytecode format | Works unchanged | Nothing |
| 1.0 `.mrb` | 1.x host whose interface types changed | Rejected at load | Recompile from source |

If you distribute a completer, ship the `.mr` source. Treat a `.mrb` as a build output for one zdeck release. zdeck keeps its own compile cache under `$XDG_CACHE_HOME/zdeck/plugins`. You never ship or manage that cache.

## Interface changes allowed in 1.x

This table is for zdeck maintainers. "Source" means `.mr` extensions. "Compiled" means `.mrb` completers. The test file checks each row. For the limit rows, the golden file `host_api.txt` pins the current values.

| Change | Source extensions | Compiled completers |
| --- | --- | --- |
| Edit a doc comment | Unaffected | Unaffected |
| Add an optional constant such as `expect pub const ICON?: String` | Unaffected | Unaffected |
| Add a host function | Unaffected | Unaffected |
| Add a record field **with** a default | Unaffected | Rejected, must recompile |
| Add a record field **without** a default | Breaks extensions that build that record, including in their own `test` blocks | Rejected, must recompile |
| Add an enum variant, such as a new `Kind` | Breaks extensions that match on every variant | Rejected, must recompile |
| Rename or remove a field, variant, or host function | Breaks | Rejected, must recompile |
| Change a host function's parameters or return type | Breaks extensions that call it | Rejected for every completer, even ones that never call it |
| Make an optional constant required | Breaks extensions without it | Rejected for extensions without it |
| Raise a limit | Unaffected | Unaffected |
| Lower a limit | May make working extensions trap | May make working extensions trap |

Two results are easy to miss:

- **Every compiled completer carries the whole interface.** A `.mrb` records every host function the interface declared when it was compiled, not only the ones it calls. That is why changing any host function's signature rejects all compiled completers.
- **Widget and parser tests build host records.** The fixture widgets construct a full `StatusContext` in their `test` blocks. A new field without a default breaks those tests, so give new fields on `StatusContext`, `Output`, `Context`, `Candidate`, `Segment`, and `Diagnostic` a default.

Only the first three rows and "Raise a limit" are compatible for every extension. Any other change breaks some 1.0 extensions. If one ships in 1.x anyway, the release notes must say which extensions break and how to fix them, for example "recompile `.mrb` completers".

## How the checks work

`crates/zdeck-providers/tests/contract_v1.rs` runs only the public host APIs. It uses a fixed fake host, so results never depend on your machine, your Git repositories, or your environment.

| Test | What it catches |
| --- | --- |
| `completer_interface_matches_golden`, `widget_interface_matches_golden`, `diagnostic_interface_matches_golden` | Any change to a type, field, default, export, constant, or host function. Doc comment edits do not count. Also checks that the generated bindings match the interface they embed |
| `host_api_constants_match_golden` | Changes to export names, module names, limits, capability names, and default capability policies |
| `every_fixture_passes_its_own_morrow_tests` | A fixture that stops compiling, or whose own `test` blocks fail |
| `completer_fixtures_match_golden_behavior` | Changed candidates, shell escaping, suffixes, audits, routing, task discovery, or task previews |
| `compiled_bytecode_behaves_like_source` | A checked-in `.mrb` that no longer loads, or behaves differently from its `.mr` source |
| `widget_fixtures_match_golden_behavior`, `diagnostic_fixtures_match_golden_behavior` | Changed widget segments, input cleaning, diagnostic parsing, or routing |
| `legacy_sources_compile_on_both_interfaces_and_modern_ones_do_not_downgrade` | A "legacy" fixture that quietly starts using 1.0-only features |
| `bytecode_built_against_0_4_must_be_recompiled` | An old `.mrb` that loads instead of being rejected |
| `load_time_verifier_rejects_each_class_of_breaking_change`, `new_widget_context_fields_need_defaults`, `new_enum_variants_break_exhaustive_matches` | The rows of the change table above |

Run the checks:

```sh
CARGO_BUILD_JOBS=2 cargo test -p zdeck-providers --test contract_v1
```

## Changing the contract on purpose

When a golden test fails, first decide where the change sits in the table above. If it is compatible, or the breakage is intended and documented, regenerate the golden files and `.mrb` fixtures:

```sh
ZDECK_BLESS_V1=1 CARGO_BUILD_JOBS=2 cargo test -p zdeck-providers --test contract_v1
git diff crates/zdeck-providers/tests/fixtures/v1
```

Review the diff line by line before you commit it. A changed `completers.txt` line means a user-visible completion changed. A rewritten `.mrb` after a Morrow upgrade means old compiled completers need recompiling. That breaks anyone who ships `.mrb` files.

Do not edit the files in `fixtures/v1/completers`, `widgets`, or `diagnostics` to make a test pass. They stand in for extensions users already have. Add a new fixture for new behavior instead.

## Fixture layout

| Path | Contents |
| --- | --- |
| `fixtures/v1/history/zdeck-0.4.mr` | The 0.4 completer interface, kept to prove old sources still compile |
| `fixtures/v1/completers/legacy_*.mr` | Completers that use only the 0.4 interface |
| `fixtures/v1/completers/modern_deploy.mr` | A completer and task provider using every 1.0 completer feature |
| `fixtures/v1/completers/*.mrb` | The same completers compiled by the current host |
| `fixtures/v1/widgets/*.mr` | A minimal widget and one that reads every kind of context field |
| `fixtures/v1/diagnostics/*.mr` | A minimal parser and a rustc-style parser that fills every field |
| `fixtures/v1/golden/*` | Pinned interfaces, contracts, host constants, and expected outputs |
