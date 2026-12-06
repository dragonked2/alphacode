"""Fail when any root Cargo integration target is absent from workflow run commands."""
from pathlib import Path
import re

root = Path(__file__).resolve().parent.parent
commands = "\n".join(path.read_text(encoding="utf-8") for path in (root / ".github/workflows").glob("*.yml"))
missing = [path.stem for path in sorted((root / "tests").glob("*.rs"))
           if not re.search(r"--test\s+" + re.escape(path.stem) + r"(?:\s|$)", commands)]
if missing:
    raise SystemExit("Integration targets missing from CI: " + ", ".join(missing))
print("All root integration targets are explicitly named in CI")
