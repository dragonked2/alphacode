# Third-party content notices

AlphaCode's own contributions are licensed under the repository's MIT
license (see `LICENSE`). The source tree also incorporates third-party
components, which remain under their own licenses and copyright holders;
the repository license does not claim exclusive ownership of them. The
incorporated components are listed below.

## JCode (MIT)

Portions of AlphaCode are derived from **JCode**
(<https://github.com/1jehuang/jcode>), a terminal coding agent originally
developed by **Jeremy Huang** and published by Solo Systems. Those portions
remain under the MIT License and the original copyright of their author.
AlphaCode's own additions and modifications are licensed under the
repository's MIT license.

```text
MIT License

Copyright (c) 2025 Jeremy Huang

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Bundled skills

- `src/alphacode_base/bundled_skills/ctf/` — the CTF technique library is
  derived from **ctf-skills** by **Lukasz Jagiello**
  (<https://github.com/ljagiello/ctf-skills>), copyright (c) 2026 Lukasz
  Jagiello, licensed under the MIT License. The full license text is bundled
  alongside the content in
  `src/alphacode_base/bundled_skills/ctf/LICENSE.ctf-skills`, and the
  derivation is also credited in that skill's `SKILL.md`.

- `src/alphacode_base/bundled_skills/craft/SKILL.md` — the bundled `craft`
  skill is an original distillation, written for AlphaCode, of the method of
  **Craft Anything** by the **ArtCraft Team** (storytold)
  (<https://github.com/storytold/craft-anything>), copyright (c) 2026
  ArtCraft Team and the Craft Anything contributors, licensed under the MIT
  License or the Apache License, Version 2.0, at your option. The full
  attribution is also carried in that skill's attribution section.

- `src/alphacode_base/bundled_skills/design-director/SKILL.md` — the bundled
  `design-director` skill is an original distillation, written for
  AlphaCode, of **design-director** by **3bdulrahmanOthman**
  (<https://github.com/3bdulrahmanOthman/design-director>), licensed under
  the MIT License, the same license as the source project. No code, schemas,
  or media assets from the original are included. The full attribution is
  also carried in that skill's attribution section and in the README's
  Contributors list.

## Claude-BugHunter (CC BY 4.0)

The following adapted reference has its own content license:

- `src/alphacode_base/bundled_skills/bugbounty/researcher-reasoning/SKILL.md`
  adapts workflow ideas from **Claude-BugHunter**, copyright (c) 2026
  **Sachin Sharma**, revision
  [`8ac4242ee0a108e65ac1343b56cce6c50ba456ef`](https://github.com/elementalsouls/Claude-BugHunter/tree/8ac4242ee0a108e65ac1343b56cce6c50ba456ef).
  Upstream skill content and this adapted reference are provided under
  [Creative Commons Attribution 4.0 International](https://creativecommons.org/licenses/by/4.0/).
  Changes include a rewrite for Alphacode's native investigation engine,
  explicit applicability and counterexamples, controlled-fixture proofs,
  bounded experiments and source-grounded lesson compilation. See that
  reference's attribution section for source files and adaptation details.

The reasoning curriculum includes brief attributed anchors and original analyst
abstractions from public HackerOne reports. Each source retains its author and
rights at the cited report URL. No license over the original report bodies is
asserted, and those bodies are not included in the distributed curriculum.
The codebygk report catalog is used as a pinned local study inventory; its
snapshot is not redistributed in this repository.
