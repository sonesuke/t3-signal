---
type: Constraint
title: OKF v0.3 Conformance
description: The /docs bundle conforms to OKF v0.3 as published in the specification's SPEC.md, which fixes the frontmatter syntax, the resolution of links and paths, the index files, and the conditions of bundle conformance.
tags:
  - t3-signal
  - constraint
  - okf
---

# OKF v0.3 Conformance

## Constraint

The `/docs` directory is an OKF v0.3 bundle. OKF is a directory of Markdown files with YAML frontmatter, and its specification fixes the structure of the bundle; the repository chooses none of it (SPEC.md §3).

- **Bundle and bundle root.** A bundle is a directory tree of Markdown files. `/docs` is the bundle root, a subdirectory of a larger repository; a bundle-root `index.md` with frontmatter identifies the bundle root. A consumer reads only the files under the bundle root and does not follow symbolic links that go out of it. Files and directories whose names start with `.` are not part of the bundle (§2, §3, §3.2).
- **Concepts.** A file whose name ends in `.md`, that is not reserved, and that has frontmatter with a non-empty `type` is a concept. A `.md` file without frontmatter or without `type` is not a concept. A file whose name does not end in `.md` is an asset. `index.md` and `log.md` are reserved filenames; producers MUST NOT use them for concepts (§3.1, §3.2).
- **Frontmatter syntax.** The file MUST start with a line that is exactly `---`, and the block ends at the next line that is exactly `---`. The frontmatter MUST parse as a YAML 1.2 mapping with the core schema. Producers MUST NOT write duplicate keys. Producers SHOULD quote values that look like numbers or booleans, for example `okf_version: "0.3"`. Producers SHOULD NOT use custom YAML tags (§4).
- **Frontmatter keys.** `type` is the only key that is always required. `title`, `description` (one sentence), `resource`, and `tags` (a YAML list of short strings) are optional. Producers MAY add extension keys; consumers MUST NOT reject documents that contain unknown keys (§4.1).
- **Body.** The body is CommonMark with GitHub Flavored Markdown tables and footnotes; producers SHOULD NOT depend on other extensions (§4.2).
- **Links and paths.** A link target and a path field value are URI references (RFC 3986). A value with a URI scheme is an absolute URL. A value that starts with `/` resolves from the bundle root. Any other value resolves from the directory of the file that contains it. Both in-bundle forms are valid. A value that resolves to a location outside the bundle root is external; consumers MUST NOT read it from the local file system. A value that contains a space or another reserved character MUST be percent-encoded. Paths are case-sensitive. Only `[text](target)` links and reference-style links are links (§6, §6.1).
- **Index files.** An `index.md` file MAY be in any directory. An index file in a subdirectory has no frontmatter. Its body groups entries under headings as `* [Title](relative-url) - short description`; entries SHOULD include the `description` from the frontmatter of the linked concept. A bundle-root `index.md` MAY have frontmatter with `okf_version` (a quoted string), `title`, `description`, and `license`. Producers SHOULD put a bundle-root `index.md` with `okf_version` in each bundle (§8, §8.1).
- **Bundle conformance.** A bundle is conformant with OKF v0.3 when each frontmatter block in a `.md` file under the bundle root parses as a YAML mapping, and each reserved file (`index.md`, `log.md`) agrees with §8 and §9 when it is present. A `.md` file without frontmatter or without `type` does not make the bundle non-conformant. Consumers MUST NOT reject a bundle because of missing optional frontmatter fields, unknown `type` values, unknown extension keys, broken links, or missing `index.md` files. A bundle MAY declare its version with `okf_version` in the frontmatter of the bundle-root `index.md` (§11.1, §11.2, §12).

## Origin

- Open Knowledge Format (OKF) v0.3 specification, `SPEC.md`: <https://github.com/open-knowledge-format/open-knowledge-format/blob/main/SPEC.md>. Sections 2 and 3 (terminology, bundle structure, reserved filenames, concepts), 4 and 4.1 (frontmatter syntax and keys), 4.2 (body), 6 and 6.1 (links and paths), 8 and 8.1 (index files, bundle metadata), 11.1 and 11.2 (bundle conformance and its consumer side), 12 (versioning).

## Requirements

- REQ-OKF-01: Every concept document under `docs/` starts with a frontmatter block that parses as a YAML 1.2 mapping and whose `type` is non-empty and names its kind.
- REQ-OKF-02: No frontmatter block under `docs/` has duplicate keys.
- REQ-OKF-03: A frontmatter value under `docs/` that looks like a number or a boolean is a quoted string.
- REQ-OKF-04: Every link under `docs/` to a file of the bundle is written so that its target, resolved as SPEC.md §6 resolves a link, lies inside `docs/`.
- REQ-OKF-05: `index.md` and `log.md` under `docs/` are used only as directory listing and history, never as concepts.
- REQ-OKF-06: An index file in a subdirectory of `docs/` has no frontmatter and lists each concept document of that directory as `* [Title](relative-url) - description`, with the concept document's `description`.
- REQ-OKF-07: The bundle-root `docs/index.md` declares `okf_version: "0.3"` in its frontmatter.
- REQ-OKF-08: No two paths under `docs/` differ only by case.
