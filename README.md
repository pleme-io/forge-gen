# forge-gen

One spec in, every surface out, and a lock that fails when a committed output drifts.

```mermaid
flowchart LR
  spec[spec / schema] --> generate
  generate -->|write| out[committed outputs]
  generate -->|--check: render to scratch, compare| lock{drift?}
  lock -->|none| ok[exit 0]
  lock -->|any file| fail[exit 1]
```

## Verbs

Four verbs (pleme-io theory `AUTOGENERATION.md` §7.1). The older names stay as
aliases: each still works and prints the canonical verb on stderr.

| Verb | What it does | Aliases that still work |
|---|---|---|
| `new` | write a starter `forge-gen.toml` | `init` |
| `generate` | render every enabled target and write it | `render` (native targets), `validate` (spec summary) |
| `generate --check` | render into a scratch directory; exit 1 on any missing, stale or changed file | `render --check` (native targets) |
| `list` | the registered generators per category | — |
| `absorb` | not built yet (rung 15) | — |

## The lock

`generate --check` compares each target's directory (`<output>/<category>/<target>`)
with the committed tree. Files outside those directories are not read.

| Case | Result |
|---|---|
| ✅ committed equals the rendering | exit 0 |
| ❌ a generated file was edited | `changed: <path>`, exit 1 |
| ❌ a rendered file is not committed | `missing: <path>`, exit 1 |
| ❌ a committed file is no longer rendered | `stale: <path>`, exit 1 |
| ❌ a generator fails or is not on `PATH` | exit 1 |

Wire it as a nix check beside `render --check`.

## Build and test

```
nix build .#checks.<system>.<check>
nix run . -- list
```
