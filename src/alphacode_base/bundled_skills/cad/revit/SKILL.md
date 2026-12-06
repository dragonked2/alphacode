---
name: revit
description: Revit/BIM playbook — IFC-based model analysis with cad_inspect, plus Dynamo and Revit Python script generation. States plainly that there is no live Revit control and no RVT parsing.
---

# Revit / BIM — IFC Analysis and Script Generation

**The honest boundary first:** Revit's `.rvt` is a proprietary binary.
AlphaCode cannot read it, and cannot control a running Revit. What is
genuinely available:

## 1. IFC analysis (native)

Revit exports IFC (`File > Export > IFC`). `cad_inspect` on that export
gives schema, project, storeys with elevations, and element counts by
class. Use it for:

- Model health questions: Are spaces modelled? How many doors/windows per
  storey count is *not* available — counts are model-wide; say so.
- Pre-flight checks before sharing a model: schema version, proxy count
  (elements that lost their class), missing project name.
- Comparing two exports (inspect both, diff the counts) after a modelling
  change.

For schedules and quantities beyond counts — areas, volumes, parameter
values — the IFC export's data is richer than this inspector reads. Say
the number needs Revit itself or a full IFC toolkit; do not estimate it
from counts.

## 2. Dynamo script generation

For repetitive in-Revit work (rename views, batch parameter writes, place
families along a path), generate a **Dynamo Python node** script. Rules:

- The script uses `RevitServices` / `clr.AddReference('RevitAPI')` in the
  standard Dynamo Python shape, takes its inputs from `IN[]`, returns via
  `OUT`, and wraps changes in the transaction Dynamo provides.
- State the Dynamo/Revit version assumptions (API names shift between
  Revit releases) and ask the user theirs if the script is version-sensitive.
- Keep scripts to the requested operation; no file deletion, no external
  calls.

Shape:

```python
import clr
clr.AddReference('RevitAPI')
from Autodesk.Revit.DB import FilteredElementCollector, Wall

doc = __revit__.ActiveUIDocument.Document  # pyRevit / RevitPythonShell shape
walls = FilteredElementCollector(doc).OfClass(Wall).ToElements()
OUT = [(w.Id.IntegerValue, w.Name) for w in walls]
```

(That snippet is the pyRevit/RevitPythonShell variant; in a Dynamo Python
node the document comes from `DocumentManager.Instance.CurrentDBDocument`.
Generate the variant for the host the user actually has.)

## 3. "Create a building" requests

Translate the request into (a) a 2D plan via `cad_dxf` the user can link
into Revit as a drafting underlay, and (b) a Dynamo/pyRevit script that
creates levels, walls, doors and windows parametrically in their model —
with wall types and family names as parameters at the top of the script,
because those names are project-specific and you cannot know them.
Never present the DXF as "a Revit model"; it is a drawing. The building
exists when the script runs in their Revit.
