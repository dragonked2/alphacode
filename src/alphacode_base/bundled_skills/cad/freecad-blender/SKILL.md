---
name: freecad-blender
description: FreeCAD and Blender playbook — generated Python scripts, and headless execution via bash only when the binary is detected installed; graceful not-installed path otherwise.
---

# FreeCAD & Blender — Script Generation, Headless When Present

Both applications are scriptable in Python and both can run headless.
The mechanism is real but conditional: **detect first, promise second.**

## Detection (always, before offering to run anything)

```bash
command -v freecadcmd freecad FreeCAD blender
```

- Found → you may generate a script and offer to run it headless.
- Not found → generate the script file anyway, tell the user exactly
  which application and version it targets and how to run it themselves,
  and stop there. Never claim a render or model was produced.

## FreeCAD

- Parametric parts: generate a script using `FreeCAD` + `Part` (or
  `Sketcher` for constrained profiles). Millimetres are FreeCAD's native
  unit — state conversions explicitly.
- Headless run: `freecadcmd script.py` (console build) executes and exits;
  have the script export its result (`Part.export`, STEP/STL export) and
  print a completion line, then verify the artifact exists and
  `cad_inspect` it if it is STL/OBJ.
- GUI macros (.FCMacro) are the same Python; generate for the console
  first — it is testable headlessly.

Shape:

```python
import FreeCAD, Part
doc = FreeCAD.newDocument("Bracket")
box = doc.addObject("Part::Box", "Body")
box.Length, box.Width, box.Height = 50, 30, 10  # mm
doc.recompute()
Part.export([box], "bracket.stl")
print("bracket.stl written")
```

## Blender

- Generate `bpy` scripts. Headless: `blender --background --python
  script.py`. Have the script save the .blend and/or export, and print a
  completion marker.
- Blender units are metres by default in scene terms; state the scale you
  assumed. Mesh exports (STL/OBJ) can be verified with `cad_inspect`.
- Clear the default scene objects explicitly in generated scripts — the
  default cube/camera/light surprise is the most common failure.

## Both

- Scripts are files the user can read before running; keep them focused,
  parameterised at the top (dimensions as named variables), and free of
  network or unrelated filesystem operations.
- A script that errors headlessly: read the actual traceback from the
  run output, fix the script, re-run. Do not report success from the
  command merely starting.
