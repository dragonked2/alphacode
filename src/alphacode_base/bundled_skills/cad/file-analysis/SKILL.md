---
name: file-analysis
description: Deep procedure for analysing CAD/BIM files with cad_inspect — per-format summaries, what each reported fact means, and the inconsistency catalogue limited to what the inspection data actually supports.
---

# CAD File Analysis — Reading a Design File Properly

`cad_inspect` returns facts. This reference turns facts into a useful
summary and a defensible inconsistency list. The discipline: **every claim
in your report must trace to a field in the inspection output.** If the
parser did not report it, do not infer it.

## DXF

Report: AutoCAD version (`acad_version`), units (`insunits`: 1=in, 2=ft,
4=mm, 5=cm, 6=m, 0=unitless/undeclared), layer table with colours, block
names, entity counts, sample texts, dimension measurements, bounds.

Reading it like a draftsperson:

- **Bounds vs. stated size.** Compare bounds size with what the user says
  the drawing should be. A 10×8 m plan whose bounds are 10000×8000 is in
  millimetres whatever the header claims — say so.
- **Layer discipline.** Entities spread over named layers is healthy. The
  inspection does not report per-layer entity counts, so judge from the
  layer table's existence and the text/dimension layers present — and say
  that is what you judged from.
- **Dimensions.** Each DIMENSION entity's `measurement` is the value the
  CAD kernel recorded. A dimension with no measurement, or a text override
  that disagrees with the measurement, is a real finding.
- **Texts** are a sample (capped). Use them to identify the drawing's
  purpose (room names, title block strings), not as an exhaustive list.

## IFC

Report: schema (IFC2x3 vs IFC4 matters for tool compatibility), project
name, storeys with elevations, element counts.

- **Storey elevations** should be monotonic and spaced like real floor
  heights (2.6–4 m residential). A storey at elevation 0 twice, or a
  0.001 spacing, usually means a modelling export problem.
- **Openings vs. rooms.** Doors + windows > 0 with `IfcSpace` = 0 means
  spaces were not modelled or not exported — room schedules and area
  take-offs will be empty. That is a finding about the model, stated as
  such.
- **Walls.** `IfcWall` + `IfcWallStandardCase` together are the wall
  total; report both numbers, not just one.
- **Proxies.** A high `IfcBuildingElementProxy` count means elements were
  exported without their real class — quantities by type will undercount.
- What counts cannot tell you: which storey an element sits on, property
  values, geometry clashes. Do not offer clash detection or quantity
  take-off from `cad_inspect` data.

## STL

Report: dialect, triangle count, bounds. **Always** state that STL has no
units and no scale reference: a "50 mm bracket" and a "50 m bracket" are
the same file. Triangle count is a rough complexity signal only; this
inspection does not check manifoldness or self-intersection — do not call
a mesh printable or broken from this data.

## OBJ

Report: vertices, faces, triangulated count, object/group names,
materials used, bounds. `mtllib` names in the report were recorded, not
loaded — materials may be missing on this machine, which affects renders,
not geometry.

## SVG

Report: viewBox, width/height attributes, element counts, title. SVG from
CAD exports is usually a *picture of* a drawing, not the drawing: paths
dominate, dimensions are baked into geometry, and scale depends on the
width/height attributes. Say that when a user expects CAD data from an SVG.

## The summary shape

Lead with what the file is and its overall size in its own units, then the
three to five facts the user most likely needs, then inconsistencies —
each tied to the field that proves it. End with what this inspection
cannot establish and what would (the native application, a fuller parser,
the user's own knowledge of the project).
