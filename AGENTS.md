# Agent instructions

Before work, read [README.md](README.md), [architecture](docs/ARCHITECTURE.md),
and [Gravity](docs/GRAVITY.md). Read the relevant working references in
`docs/temporary/` while they exist. Follow accepted rules and contracts.
Read [the glossary](docs/GLOSSARY.md) for domain work and follow its
maintenance instructions below. Use ASD-STE100 Simplified Technical English for
prose and new names. Preserve required interfaces and established technical terms.

## Documentation

Keep the permanent document set as small as possible. A permanent document
owns information readers will need to understand Rustward or guide future
decisions throughout the life of the project, including after development ends.
Prefer a short addition to an existing permanent document. Keep implementation
details, draft designs, plans, open work, and test records in `docs/temporary/`.

Always ask the user before creating a new uppercase-named permanent Markdown
document or promoting a temporary document to permanent. Explain why the
document should exist, why the existing documents cannot cover its purpose,
and its proposed contract. State who it serves, what information it owns,
and where its scope ends. Wait for explicit approval before creating or
promoting the document.

Put permanent Markdown files at the repository root or directly in `docs/`.
Use uppercase letters before the `.md` extension only for permanent documents.
Use lowercase filenames in `docs/temporary/`. Hyphens can separate words.
Never reference a temporary document from a permanent document. Temporary
documents can reference permanent documents.

Record each temporary document's scope, status, removal condition, and
destination for lasting content in the document or the temporary index.
Before removal, transfer enduring decisions to their permanent owners and
preserve required evidence in maintained tests or retained artifacts. Complete
or transfer open work and update affected references. Remove the temporary
folder when it has no remaining work. Accepted rules and contracts remain
in force while their supporting references are temporary.

Update the document that owns the affected behavior or decision. Keep README.md
and the architecture overview consistent with changes to setup, structure, or
implementation status. Mark implemented behavior, accepted future contracts,
and proposals explicitly.

## Repository work

Keep the executor generic. Use established Linux infrastructure where it reduces
custom code. Do not add Ansible-specific behavior to the execution core. Keep
production deployment in the deployment repository. Implementation does not authorize
live tasks, schedule migration, or production deployment.

Use synthetic inputs and credentials. Do not copy secrets into code, tests,
logs, or documentation.

Keep source and useful artifacts on persistent storage. Put worktrees under
$HOME/worktrees/rustward and reports under $HOME/artifacts/rustward. Use /tmp
only for disposable scratch. Do not prune missing worktrees or run Git garbage
collection during recovery. Active processes do not survive replacement.

### Verification

Run `just check` before completion. Run `just web-test` for console changes,
including the embedded assets and browser API. Check affected views in both
themes. Run `just acceptance-container` (A01–A10) for host integration or
acceptance runner changes. When scopes overlap, run all applicable checks.
The pre-push hook still requires A01–A10. Use the
[development instructions](README.md#development) for setup and version selection.

Add focused tests for behavior and failure paths. Report failed and skipped
checks. Distinguish fixture checks from execution evidence. Keep the Cargo
lockfile in version control and include dependency changes when a commit is
requested.

### Comments

Keep a comment when a technical constraint is necessary to change code safely.
For example, a PID can be reused, so process checks also need the start time.
Remove stale comments and comments that restate the code.

When a comment justifies a workaround, ask how to address the underlying
problem before changing that code or comment. When it records an important
design decision, ask where to document the decision first. For example,
the choice to block dispatch after uncertain external work belongs to P02.
Reuse existing decisions and continue independent work.

### Git

Keep changes within the task. Work directly on main; create a branch only when
explicitly requested. Commit and push only when requested. Stage only task files.
If a branch is requested, use feat/, fix/, docs/, refactor/, test/, or chore/
prefixes.

## Domain language maintenance

### Terminology principles

The user selected these practices. Source attributions are user-supplied;
see [DDD sources](#ddd-sources).

- Foundational DDD (Evans, 2003; Vernon): use precise shared language in code,
  scope it to bounded contexts, and revise it as domain understanding improves.
- Explicit DDD guidance (Evans, Fowler): remove ambiguity and inconsistencies.
- CQRS / EventStorming convention: use imperative command names (`CancelRun`)
  and past-tense event names (`RunCancelled`). These examples do not define
  interfaces or transitions, or require CQRS or event sourcing.
- Rustward-selected optional practice: maintain the formal glossary.
- The user selected narrow terminology checks on 2026-12-17. Run
  `just check-repository` to check authored prose, source and tests.
  [The checker](scripts/check_repository.py) flags specific phrases and
  suggests glossary terms. Review context separately, especially where
  external interfaces or service logs use similar words. Agree on terms and
  scope before adding checks.

A bounded context defines where a domain model and its language have one
meaning. Rustward has not assigned separate contexts. Record different meanings
with their contexts when needed; resolve inconsistent meanings within a context.
Use agreed terms in code, tests, documentation, and discussions.

### Use and maintain

Use the precise term when a distinction matters, such as task definition versus
input value. Preserve required public interfaces when terminology changes.

After a terminology decision, update its definition and any proposed marker in
the glossary and record its source. Keep implementation contracts and
accepted policy in their source documents. A glossary edit alone must not accept
a proposed behavior. Use examples to resolve ambiguity before introducing new
synonyms. Revise definitions as domain understanding improves. Check affected
code, tests, and documents for inconsistent usage when a definition changes.
Record context boundaries when they become necessary; do not infer them from
module names alone.

During every task that uses domain concepts:

- Read relevant entries, use accepted terms, and avoid listed alternatives within
  their contexts. Preserve
  external interface names and explain their mappings when needed.
- Ask the user about a new concept, ambiguous use, changed meaning, or obsolete
  term. Propose wording and explain its effect with a concrete example. Use a
  structured question tool when available.
- Reuse known answers and authorization. Wait for required answers before
  dependent work. Silence is not acceptance. Continue independent work and
  record deferred meanings and consequences without repeatedly asking.
- Check definitions and relationships with normal and boundary scenarios.
  Compare them with code and report differences. Identify when domain expertise
  is missing; code does not establish intended meaning.
- Record resolved changes during the task, with their source and reason. Keep
  unconfirmed meanings proposed. Check affected references and record remaining
  naming differences after changes or deletions. Do not rename unrelated code or
  change public interfaces without authorization. If edits are outside scope,
  present the proposed glossary change instead.

Determine context boundaries from domain meaning, not repository or deployment
structure. Include technical terms only when they have a project-specific
meaning. No task must complete the whole glossary. These practices do not
require aggregates, repositories, events, or other DDD patterns.

### DDD sources

References for the project terminology principles:

- [Eric Evans, Domain-Driven Design Reference](https://www.domainlanguage.com/ddd/)
- [Martin Fowler, Ubiquitous Language](https://martinfowler.com/bliki/UbiquitousLanguage.html)
- [Vaughn Vernon, Domain-Driven Design Distilled](https://www.informit.com/store/domain-driven-design-distilled-9780134434421)
