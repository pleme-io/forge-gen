# Forge Gen — Unified Code Generator from OpenAPI Specs

> **★★★ CSE / Knowable Construction.** This repo operates under **Constructive Substrate Engineering**. The Compounding Directive (operational rules: solve once, load-bearing fixes only, idiom-first, models stay current, direction beats velocity) is in the org-level pleme-io/CLAUDE.md ★★★ section. Read it before non-trivial changes.


<!-- Blackmatter alignment: pillars 3, 12 -->
<!-- See ~/code/github/pleme-io/BLACKMATTER.md for pillar definitions. -->

## Blackmatter pillars upheld

- **Pillar 3** (API generation): Forge Gen IS Pillar 3. One OpenAPI spec → SDKs (Rust/Go/Python/JS/Java/Swift) + gRPC proto + GraphQL schema + REST server + MCP server + IaC (Pangea/Terraform/Pulumi/Crossplane/Ansible) + completions + docs. Never hand-write two copies of the same schema.
- **Pillar 12** (Generation over composition): the unified `--iac`, `--sdks`, `--servers`, `--mcp`, `--completions`, `--schemas`, `--docs` flags make "can this be generated?" the first question for every API surface.

## Build & Test

```bash
cargo build
cargo test           # 257 tests
cargo run -- generate --spec spec/openapi.yaml --sdks rust,go --mcp mcp-rust
cargo run -- list    # show all registered generators
cargo run -- list --category completion  # filter by category
```

## Architecture

Unified CLI orchestrating multiple code generation backends from a single OpenAPI spec.
Invokes external tools (openapi-generator-cli, iac-forge, mcp-forge, completion-forge) in parallel.

### Generator Categories

| Category | Backend Tool | Generators |
|----------|-------------|------------|
| **SDK** | openapi-generator-cli | go, python, javascript, typescript (+4 variants), java, ruby, csharp, rust, kotlin, swift, dart, php, perl, elixir, scala, haskell, c, cpp, lua, r, ocaml, clojure, elm, powershell, bash (28 targets) |
| **Server** | openapi-generator-cli | go-server, python-fastapi, rust-axum, spring, kotlin-spring (5 targets) |
| **Schema** | openapi-generator-cli | graphql-schema, protobuf-schema, mysql-schema, postgresql-schema (4 targets) |
| **Doc** | openapi-generator-cli | markdown, html, asciidoc, plantuml (4 targets) |
| **IaC** | iac-forge | terraform, pulumi, crossplane, ansible, pangea, steampipe (6 targets) |
| **Helm** | iac-forge | helm (1 target) |
| **MCP** | mcp-forge | mcp-rust (Rust MCP server with rmcp 0.15) |
| **Completion** | completion-forge | skim-tab (YAML), fish (shell completions) |

### Modules

| Module | Purpose |
|--------|---------|
| `commands/generate.rs` | `TaskRunner` trait + `execute_task()`, parallel/sequential dispatch via `JoinSet` |
| `commands/list.rs` | List all registered generators with categories |
| `commands/init.rs` | Create starter `forge-gen.toml` manifest |
| `commands/validate.rs` | Parse and summarize OpenAPI spec |
| `manifest.rs` | `forge-gen.toml` manifest loading + CLI merge, `HasTargets` trait for generic CSV parsing |
| `registry.rs` | Static generator registry (51 generators across 8 categories), `Category` with `FromStr + Display` |

### CLI Flags

```
--spec <path>             OpenAPI spec (YAML or JSON)
--output <dir>            Output directory (default: ./generated)
--sdks <list>             Comma-separated SDK targets or "all"
--servers <list>          Comma-separated server targets or "all"
--iac <list>              Comma-separated IaC backends or "all"
--helm <list>             Comma-separated Helm targets or "all"
--mcp <list>              Comma-separated MCP targets or "all"
--mcp-name <name>         Project name for MCP generation
--completions <list>      Comma-separated completion formats or "all"
--completion-name <name>  CLI command name for completion generation
--schemas <list>          Comma-separated schema targets or "all"
--docs <list>             Comma-separated doc targets or "all"
--manifest <path>         Path to forge-gen.toml (default: ./forge-gen.toml)
--parallel                Run generators in parallel (default: true)
```

### Manifest (`forge-gen.toml`)

```toml
templateDir = "templates"   # optional: default `-t` for every openapi-generator target

[spec]
path = "spec/openapi.yaml"

[output]
dir = "./generated"

[sdks]
targets = ["go", "rust", "typescript"]

[sdks.templateDirs]         # optional: per-target `-t`, wins over templateDir
go = "templates/go"

[sdks.overrides.go]         # optional: per-target --additional-properties
packageName = "myapi"

[mcp]
targets = ["mcp-rust"]
name = "my-api"

[iac]
backends = ["terraform", "pulumi"]

[completions]
targets = ["skim-tab", "fish"]
name = "my-tool"
icon = "☁"
grouping = "auto"          # auto, tag, path, or operation-id
aliases = ["mt"]
```

### Templates and additional properties (openapi-generator targets)

| Field | Shape | Passed as |
|-------|-------|-----------|
| `templateDir` (top level) | string path | `-t <dir>` for every target in `sdks`, `servers`, `schemas`, `docs` |
| `<section>.templateDirs.<target>` | string path | `-t <dir>` for that target; wins over `templateDir` |
| `<section>.globalProperties.<target>` | table of strings | `--global-property k=v,...` for that target, e.g. `modelDocs = "false"`; a `,` or `=` is refused |
| `<section>.overrides.<target>` | string to string table | `--additional-properties k=v,...`, sorted by key, merged over `--additional-properties` from the CLI (manifest wins) |

- Relative paths resolve against the manifest's directory. A missing directory is `ManifestError::TemplateDirMissing`, naming the field.
- A key or value with `,` or `=` is `ManifestError::AdditionalPropertyDelimiter`, naming the section, target and key.
- `templateDirs` / `overrides` / `globalProperties` on `iac`, `helm`, `mcp`, `grpc` or `completions` is `ManifestError::UnsupportedField`: those backends take no openapi-generator templates.
- Without `overrides` for a target, the CLI `--additional-properties` string passes through verbatim.

## Native render targets (`forge-gen render`)

Targets rendered in-process (minijinja) from a spec directory (or, for `*-types`, one schema file) into one file.

```
forge-gen render --target <t> --input <dir> --out <file.go> --package <pkg> \
  [--template-dir <dir>] [--property k=v ...] [--check]
forge-gen render --manifest forge-gen.toml [--check]
forge-gen render --target go-ops ... --per-family    # go-ops only; manifest: layout = "per-family"
```

```toml
[render.go-events]
input = "spec/events"
out = "events/events_gen.go"
package = "events"
templateDir = "templates/events"   # optional
[render.go-events.properties]       # optional, `props.<key>` in templates
dataschemaPrefix = "urn:example"
```

| Rule | Behaviour |
|---|---|
| Output | header `// Code generated by forge-gen render <t>. DO NOT EDIT.`, then one `// forge-gen:lock <key> <value>` line per published entry, then the body (`#` instead of `//` for `blue-types`) |
| Templates | built-ins per target; a `templateDir` file with the same name overrides one, a new name is includable, and every `append/*` template renders after the body in name order |
| Properties | `props.<key>`; an undefined name is an error (strict), never an empty string |
| Append-only | the previous output's lock lines are frozen: a changed or removed entry is `frozen` in both modes and nothing is written; an ordered target also refuses a new key that sorts before the last published one |
| Receipt | one JSON line per target: `target, out, mode, status, inputs, sha256, problems` |
| Exit | 0 `clean`/`written`, 1 `drift`/`frozen`, 2 `error` (the max over a manifest) |

### `go-events`

```
forge-gen render --target go-events --input spec/events --out events/events_gen.go --package events \
  [--property dataschemaPrefix=urn:example] [--property types=Sensitive:string] [--check]
```

Input: one `<subject>.v<N>.yaml` per published version (example: `examples/events`).

```yaml
subject: cdc.<schema>.<table>.<op>   # dot-separated [a-z][a-z0-9_-]* segments; <token> segments need pattern: true
version: 1
stream: CDC                          # [A-Za-z0-9_-]+
pattern: true                        # optional; a wildcard family, file name drops the <>: cdc.schema.table.op.v1.yaml
type: ChangeEvent                    # optional Go type name; default <Subject>V<N>
dataschema: urn:x:cdc:1              # optional; default <dataschemaPrefix>:<subject>:v<N>, prefix default urn:schema
types:                               # optional named scalars for this file; the property `types=Name:base,...` declares them for all files
  Sensitive: string                  # or {base: string, go: secure.Sensitive, import: example.com/secure}
fields:
  - {name: op, type: string, required: true, enum: [insert, update, delete]}
  - {name: after, type: map}
  - {name: row_token, type: Sensitive}
  - {name: schema, type: string, goName: SchemaName}
x-owner: billing                     # any x-<key> or ext: {<key>: ...} reaches templates as ext.<key> (file and field level)
```

| Field type | Accepted spellings (JSON Schema / AsyncAPI payload spellings map 1:1) | Go |
|---|---|---|
| string | `string` | `string` |
| time | `time`, `string` + `format: date-time` | `time.Time` |
| bytes | `bytes`, `string` + `format: byte` | `[]byte` |
| strings | `strings`, `[]string`, `array` + `items: {type: string}` | `[]string` |
| map | `map`, `map[string]string`, `object` + `additionalProperties: {type: string}` | `map[string]string` |
| bool | `bool`, `boolean` | `bool`, `*bool` when optional |
| int | `int` | `int`, `*int` when optional |
| int32 | `int32`, `integer` + `format: int32` | `int32`, `*int32` when optional |
| int64 | `int64`, `integer`, `integer` + `format: int64` | `int64`, `*int64` when optional |
| float64 | `float`, `float64`, `number`, `number` + `format: double` | `float64`, `*float64` when optional |
| declared | a `types:` name | the declared Go type, never its base; the base picks the required check and whether enum applies |

Output: `Token`, `Schema` + `Schemas` (subject, version, dataschema URN, stream, fingerprint, `Pattern`, `Tokens` with name and segment position), `Schema.Matches` (a token matches any one non-empty segment), `SchemaFor` (exact subjects first, then patterns), one struct per version with `Schema()` and `Validate()` (required string/time/bytes/strings/map non-zero, enum membership; an optional enum admits `""`).
Fingerprint: `sha256:` over canonical JSON of subject, version, stream, pattern and each field's name, type (a declared type by its name), required and enum. A stream change is a routing change and so a contract change. Description, dataschema, `type` and `goName` stay outside it. Lock key `<subject>.v<N>`: a published fingerprint is frozen and a published version cannot be removed.
Refused: enum on a non-string base, an unknown type (the message lists declared ones), a field that becomes `Schema`/`Validate` (set `goName`), a struct or declared type named `Schema`/`Schemas`/`SchemaFor`/`Token`, a duplicate field, `mask`, a pattern flag that disagrees with the tokens, a repeated token, both `x-k` and `ext.k`, unknown keys, a file name that is not `<subject>.v<N>.yaml`, two declarations that become one Go type.
Templates: `file.go.j2`, `event.j2`, `validate_field.j2`; `e.ext`, `f.ext`, `e.tokens`, `e.pattern` are in the context.

### `go-migrations`

```
forge-gen render --target go-migrations --input migrations --out schema/migrations_gen.go --package schema [--check]
```

Input: `NNNN_name.sql` (at least four digits, one width for all, versions from 1, name `[a-z][a-z0-9_]*`; example: `examples/migrations`).
Output: `Migration{Version, Name, SHA256, SQL}` and `Migrations` in version order; each SQL body is a `const` (raw string, or a quoted one when it holds a backtick).
Append-only (ordered): lock key `NNNN`, value `<name> sha256:<hex>`. An edited, renamed or removed migration is `frozen`, and so is a new one that sorts before the last published version.

### `go-ops`

```
forge-gen render --target go-ops --input spec/ops --out ops/ops_gen.go --package ops \
  [--property maskKinds=full,partial,hash] [--property maskCategories=pii,secret] [--property types=Sensitive:string] [--check]
```

Input: one `<family>.yaml` per op family (example: `examples/ops`).

```yaml
family: orders
backend: warehouse                # optional, family level
types: {Sensitive: string}        # optional named scalars, as go-events
ops:
  - id: orders.recent             # dotted identity; or name: snake_case; at least one
    method: RecentOrders          # optional Go method; default Pascal(name or id)
    verb: list                    # get | list
    description: Orders of the last day.
    resource: orders
    caps: {rows: 500, timeout: 30s}   # timeout <n><ns|us|ms|s|m|h> -> time.Duration
    mask: [pii]                   # op-level mask categories; closed only when maskCategories is set
    credential: reader
    deny: [internal_notes]
    ran: "orders recent --since {since}"
    params:
      - name: since               # a param without type is a string
    returns:                      # alias of row; declare one of them
      - {name: order_id, type: string, required: true}
      - {name: email, type: string, mask: partial}
    x-owner: sales                # x-<key> / ext: {<key>: ...} pass through as ext.<key> (family, op, field)
```

Output: `Verb`, `MaskKind` (one const per kind, `MaskNone` = absent), `Param`, `Column`, `Caps`, `Spec` (Family, Backend, ID, Name, Method, Verb, Description, Resource, Caps, Masks, Credential, Deny, Ran, Params, Columns) + `Specs` + `SpecFor` (by name or id), one `<Method>Params` struct with `Validate()` and one `<Method>Row` struct per op, and one `Reader` interface (`get` returns the row, `list` a slice).
Mask kinds: the closed column set comes from the `maskKinds` property (default `full,partial,hash`); a row field's `mask` outside it is refused, and so is a mask on a param.
Refused: a verb other than get/list, an empty row, both `row` and `returns`, a bad `caps` value or key, repeated mask categories or deny entries, a param that becomes `Validate`, an op without name or id, two ops that become one `Reader` method or one name, a generated type that another declaration names, a file name that is not `<family>.yaml`, unknown keys. Field types as `go-events`.
Templates: `file.go.j2`, `op.j2`, `validate_field.j2`; `families`, `o.ext`, `f.ext`, `o.caps`, `o.spec_literal` are in the context.

Per-family layout: `--per-family` or `layout = "per-family"` in the manifest entry. `--out` is then a directory, each family renders to `<out>/<family>/zz_generated.go` as `package <family>` with its own `Spec` types, `Specs` and `Reader`, and one receipt per family. A `<out>/*/zz_generated.go` that no family declares is reported as `drift` in both modes and is never deleted. A family that is a Go keyword is refused. Example: `examples/ops-per-family`. Other targets refuse the layout.

### `go-types`, `rust-types`, `blue-types`

```
forge-gen render --target go-types   --input spec/model-socket.schema.yaml --out go/types_gen.go      --package socket   [--check]
forge-gen render --target rust-types --input spec/model-socket.schema.yaml --out rust/model_socket.rs --package unused   [--check]
forge-gen render --target blue-types --input spec/model-socket.schema.yaml --out blue/contract.b      --package contract [--check]
```

Input: one JSON Schema 2020-12 file (YAML or JSON) with `x-contract: {name, wire, revision, strict, lenient}` and `$defs` (example: `examples/schema-types`, the model-socket contract). One IR (`src/render/schema.rs`) feeds all three.

| Schema | IR | Go | Rust | blue |
|---|---|---|---|---|
| object + properties | struct; strict when `additionalProperties: false` (must agree with `x-contract`) | struct, pointer when optional | struct, `Option` when optional, `deny_unknown_fields` when strict | map checked by `problems_<t>` |
| string `enum` (def or inline `<Owner><Field>`) | enum | `type T string`, consts, `Valid()` | enum + `ALL`, `as_str` | `UPPER = %w[...]` |
| `oneOf` arms of distinct JSON kinds | sum | struct of arms + Marshal/UnmarshalJSON | `#[serde(untagged)]` enum | kind dispatch |
| array / `additionalProperties: {schema}` / `{type: object}` | list / map / free | `[]T` / `map[string]T` / `map[string]any` | `Vec` / `BTreeMap` / `Map<String, Value>` | list / map / map |
| `const`, `minLength`, `minimum`, `minItems`, `pattern`, `default`, `type: [t, "null"]` | rules | `Validate() error` | `validate()` | `problems_<t>` |

API: Go `Decode<T>(data) (T, error)` (`*Invalid{Problems}`), `Validate()`, `WithDefaults()`; Rust `decode_<t>(&str) -> Result<T, Vec<String>>`, `validate()`, `with_defaults()`; blue `problems_<t>(value, path?)`, `decode_<t>(text)` -> `kyohi::ok(map)` or `refused([:bad_request, why])`, `<T>_DEFAULTS`. Decode runs one checker over the raw JSON: missing, unknown (strict only), JSON kind, then the rules.
Problems: `missing <path>`, `unknown field <path>`, `<path> is one of a, b`, `<path> version <v> is not served; legal: <c>` (const), `<path> is at least <n>[ characters long]`, `<path> has at least <n> entries`, `<path> matches <pattern>`, `<path> is a string|an integer|a boolean|a list|an object`, `the <type> is not an object|not JSON`. Paths are dotted; an item of an object list is `a <type words>` (`a message role`), a scalar item `an entry of <path>`, a map value `<path>.<key>`.
Lock: one line `<name> <revision> sha256:<hex of the schema bytes>`; it is rewritten on a schema change (not append-only), so `--check` drifts on any schema byte change.
Refused (`$defs.<Def>: <keyword> is not supported...`): any keyword outside the table (`anyOf`, `allOf`, `maximum`, `number`, `patternProperties`, ...), a `pattern` beyond `^lit$` / `^(lit|lit.+|lit.*)$`, `oneOf` arms sharing a JSON kind, an inline name that another declaration holds, a `$ref` outside `#/$defs/`, an `x-contract` strict/lenient list that disagrees with a def.
Templates: `file.go.j2` / `file.rs.j2` / `file.b.j2` (runtime) and `type.j2`. blue bodies are laid out in Rust at blue fmt's 80 columns so `blue check` passes as generated.
Verify by hand after a change (no go or blue in the nix sandbox): `cd examples/schema-types/go && gofmt -l . && go vet ./... && go test ./...` (request, gate, presence and roundtrip vectors; an optional list, map or free object is `omitzero`, so a missing one and an empty one stay apart) and `blue check blue/contract.b && blue test blue/contract.b`. The Rust module is compiled and run against the vectors inside `cargo test` (`types_tests.rs`).

### `python-client`

```
forge-gen render --target python-client --input openapi.yaml --out shelf.py --package unused [--property operations=listThings,addThing] [--property mode=async] [--check]
```

Input: one OpenAPI 3.1 contract. Output: one Python file (Pydantic 2, httpx): the models the chosen operations reach, `Client` with one typed method per operation, `RefusedError` with the typed problem, and `OPERATIONS`, a catalog that carries each `x-<word>` of an operation as a typed field. Clean under pyright strict; it is not laid out by ruff, so a consumer lists the file under `extend-exclude`.

| Contract | Python |
|---|---|
| object / string `enum` / other schema | model / `StrEnum` / `type` alias; inline `enum` is a `Literal` |
| reached only from a request body | unknown field refused; anything an answer carries ignores a new field |
| `anyOf: [X, {type: "null"}]`, not required | `X \| None` |
| header parameter `X-On-Behalf-Of` (also path level) | keyword `on_behalf_of` |
| any answer that is not 2xx, a redirect included | `RefusedError(status, problem, text)` |

Refused by name: `allOf`, `oneOf`, an unnamed object inside another, a format other than date and date-time, two names that become one, an operation that lacks an `x-` word the others have.
Verify by hand after a change: `cd examples/python-client/python && uv run --with pydantic,httpx,pytest pytest` and `pyright`.

## Design Decisions

- **External tool dispatch** — does NOT embed generators; invokes `openapi-generator-cli`, `iac-forge`, `mcp-forge`, `completion-forge` as subprocesses
- **Parallel by default** — JoinSet-based concurrent execution
- **TaskRunner trait** — single `execute_task()` eliminates boilerplate across 5 generator types
- **HasTargets trait** — generic `parse_csv_or<T>()` replaces 5 duplicated CSV parsers
- **Registry is static** — all generators known at compile time (51 total across 8 categories)
- **Nix build** — substrate `rust-tool-release-flake.nix` pattern
