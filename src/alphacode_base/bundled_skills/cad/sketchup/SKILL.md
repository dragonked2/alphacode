---
name: sketchup
description: SketchUp playbook — Ruby script generation for the Ruby Console / Extension Manager, DXF import as the drawing path, and honest limits (no SKP parsing, no live control). Fusion 360 and 3ds Max script-generation notes included.
---

# SketchUp — Ruby Script Generation

`.skp` is proprietary; AlphaCode cannot parse it and cannot control a
running SketchUp. The genuine mechanisms:

## 1. Ruby scripts

SketchUp's Ruby API runs inside the application. Generate a `.rb` file
the user loads via the Ruby Console (`load 'path/to/script.rb'`) or
installs as an extension. Rules:

- Wrap model changes in `model.start_operation(name, true)` /
  `commit_operation` so the work is one undo step.
- Units: SketchUp's internal unit is **inches** regardless of display
  settings — convert in the script (`25.4.mm` style helpers exist:
  use `.mm`, `.cm`, `.m` on numerics) and say so.
- Keep scripts to the requested geometry; print a console summary.

Shape:

```ruby
model = Sketchup.active_model
model.start_operation('Base plate', true)
ents = model.active_entities
face = ents.add_face([0, 0, 0], [100.mm, 0, 0], [100.mm, 60.mm, 0], [0, 60.mm, 0])
face.pushpull(10.mm)
model.commit_operation
puts 'Base plate created: 100 x 60 x 10 mm'
```

## 2. DXF as the exchange path

SketchUp Pro imports DXF. A plan generated with `cad_dxf` can be brought
in as linework (it arrives flat, at the DXF's units — warn the user to
check the import unit option matches the spec's units). Conversely, a
SketchUp export to DXF can be read back with `cad_inspect`.

## Fusion 360 and 3ds Max (script generation only)

- **Fusion 360** runs Python scripts through its own Scripts and Add-ins
  dialog (`adsk.core`, `adsk.fusion`). Generate a script with a `run`
  entry point, parameters at the top, and instructions to add it via
  Shift+S → Scripts. Nothing runs from outside Fusion.
- **3ds Max** accepts MAXScript and Python (`pymxs`) inside the app.
  Generate the script file and say where it runs (MAXScript Listener /
  Scripting menu). No external control is offered or implied.
- For both: the deliverable is a reviewed script plus run instructions —
  never a claim that a model was created.
