---
name: autocad
description: AutoCAD playbook — DXF round-trip as the native mechanism, AutoLISP script generation for in-application automation, and honest limits (no live control of AutoCAD, no DWG parsing).
---

# AutoCAD — Working Through DXF and AutoLISP

AlphaCode has no live connection into a running AutoCAD and does not read
DWG. The two genuine mechanisms are:

## 1. DXF round-trip (primary)

- Read any AutoCAD drawing the user exports/saves as **ASCII DXF** with
  `cad_inspect` (DWG → ask them to `SAVEAS` DXF, ASCII flavour; binary DXF
  is refused by the inspector with that instruction).
- Produce new drawings with `cad_dxf`. AutoCAD opens the result directly
  (`OPEN` accepts .dxf). This covers plans, plates, schematics and
  annotation work in 2D.
- Modifying an existing drawing = inspect → rebuild the affected geometry
  as a new DXF. Be explicit that block-internal geometry and proprietary
  objects (AEC walls, dynamic block parameters) do not survive a DXF
  round-trip through a simple writer; for those, use AutoLISP instead.

## 2. AutoLISP generation (in-application automation)

For operations inside the user's drawing (renaming layers across hundreds
of entities, inserting blocks, editing attributes), generate an AutoLISP
file for the user to load with `APPLOAD`. Rules:

- The script does exactly the requested operations, on the selection or
  layers named — no file writes outside the drawing, no shelling out
  (`(command "SHELL" ...)` is never acceptable in a generated script).
- Print a summary at the end (`(princ "...")`) so the user sees what ran.
- Tell the user to run it on a copy first for bulk edits.

Example shape — create standard layers:

```lisp
(defun c:ACLAYERS ( / )
  (command "_.-LAYER" "_M" "WALLS" "_C" "7" "" "")
  (command "_.-LAYER" "_M" "DOORS" "_C" "3" "" "")
  (command "_.-LAYER" "_M" "WINDOWS" "_C" "5" "" "")
  (command "_.-LAYER" "_M" "DIMS" "_C" "2" "" "")
  (princ "\nACLAYERS: 4 layers created or updated.")
  (princ)
)
```

## AutoCAD on Windows via COM — what to say

AutoCAD exposes ActiveX/COM automation on Windows. AlphaCode does not
drive it directly in this version. If a user wants live automation, the
honest offer is a generated script (AutoLISP above, or a .NET/VBA macro
they run inside AutoCAD) — not a claim that you can control their session.

## Troubleshooting AutoCAD errors, from evidence

- "Invalid DXF" on open: check the file starts with the `0/SECTION`
  group-code framing (`read` the first lines); a JSON or HTML error page
  saved as .dxf is the usual cause.
- Drawing opens at the wrong scale: units mismatch — compare
  `cad_inspect` bounds against expected size (see the `file-analysis`
  reference) before touching geometry.
- Missing text: R12 DXF text is single-line and capped at 250 characters;
  multi-line annotation belongs in the CAD file as separate TEXT entities.
