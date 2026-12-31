"""Check the single release number used across hosted clients."""
import json
import os
from pathlib import Path
import tomllib

root = Path(__file__).parent
npm = json.loads((root / "javascript/package.json").read_text())
python = tomllib.loads((root / "python/pyproject.toml").read_text())["project"]
contract = (root / "openapi/openapi.yaml").read_text().splitlines()
version = next(line.split()[1] for line in contract if line.startswith("  version: "))
if not (npm["version"] == python["version"] == version):
    raise SystemExit("Set the same version in package.json, pyproject.toml and openapi.yaml")
if len(version.split(".")) != 3 or any(str(int(n)) != n for n in version.split(".")):
    raise SystemExit("Expected a stable X.Y.Z release")
if os.getenv("GITHUB_EVENT_NAME") == "release" and os.environ["GITHUB_REF_NAME"] != "geocode-v" + version:
    raise SystemExit("Release tag must match geocode-v" + version)
print(version)
