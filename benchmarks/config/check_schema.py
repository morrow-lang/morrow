"""Cross-check complete machine inputs with an independent Draft 2020-12 validator.

Run from the checkout after cargo build --release.
uv run --no-project --with jsonschema python benchmarks/config/check_schema.py
"""

import json
import subprocess
import tempfile
from pathlib import Path

from jsonschema import Draft202012Validator

cli = "target/release/morrow"
machine = "examples/config/machine.mr"
schema = json.loads(subprocess.check_output(
    [cli, "config", "schema", machine, "--of", "input", "--strict"]
))
Draft202012Validator.check_schema(schema)
validator = Draft202012Validator(schema)
# Avoid cross-field guest predicates here. The schema describes the input domain.
cases = [
    {}, {"web": {}}, {"web": {"banner": None}}, {"packages": []},
    {"extraPorts": [1 << 64]}, {"bad": False}, {"web": {"enabled": False}},
    *[{"extraPorts": [80, port]} for port in (0, 1, 65535, 65536)],
    {"web": {"name": "bad"}}, {"packages": ["ok", 1]},
    *[{"web": {"port": port}} for port in (0, 1, 443, 65535, 65536, None, "80", False)],
]
for value in cases:
    valid = validator.is_valid({"machine": value})
    result = subprocess.run(
        [cli, "config", "eval", machine, "--strict", "--arg", "machine=" + json.dumps(value)],
        capture_output=True,
    )
    if result.returncode != (0 if valid else 1):
        raise AssertionError((value, valid, result.stderr))

patch_schema = json.loads(subprocess.check_output(
    [cli, "config", "schema", machine, "--fn", "production", "--of", "input", "--strict"]
))
Draft202012Validator.check_schema(patch_schema)
validator = Draft202012Validator(patch_schema)
edits = [
    {}, {"web": {}}, {"web": {"banner": None}}, {"web": {"banner": "changed"}},
    {"web": {"banner": 3}}, {"web": {"porrt": 443}},
    *[{"web": {"port": port}} for port in (0, 1, 8443, 65535, 65536)],
]
for edit in edits:
    valid = validator.is_valid({"edit": edit})
    result = subprocess.run(
        [cli, "config", "eval", machine, "--fn", "production", "--strict",
         "--arg", "edit=" + json.dumps(edit)],
        capture_output=True,
    )
    if result.returncode != (0 if valid else 1):
        raise AssertionError((edit, valid, result.stderr))
    if valid:
        web = edit.get("web", {})
        plan = json.loads(result.stdout)
        assert plan["web"]["banner"] == web.get("banner", "ready")
        assert plan["firewall"] == sorted({22, web.get("port", 443)})
print(f"{len(cases) + len(edits)} schema cross-checks passed")

# Compare signed decimal property names against the same integer intervals
# used by the decoder. Include both extrema, invalid spellings and the first
# out-of-range values beyond each boundary.

with tempfile.TemporaryDirectory() as tmp:
    source = Path(tmp) / "routes.mr"
    for lo, hi in [(-15, -3), (-1234, 123), (1, 65535), (0, 0), (10, 10),
                   (-(1 << 63), (1 << 63) - 1)]:
        source.write_text(f"""
type Key = Int where self >= {lo} && self <= {hi}
pub pure fn main(routes: Map<Key, String>) -> Int {{ routes.len() }}
""")
        schema = json.loads(subprocess.check_output(
            [cli, "config", "schema", str(source), "--of", "input", "--strict"]
        ))
        Draft202012Validator.check_schema(schema)
        validator = Draft202012Validator(schema)
        for key in ["01", "00", "+1", "-0", "0.0", ""]:
            assert not validator.is_valid({"routes": {key: "x"}}), key
        for n in [lo-1, lo, lo+1, hi-1, hi, hi+1, *range(-1500, 1500)]:
            valid = validator.is_valid({"routes": {str(n): "x"}})
            assert valid == (lo <= n <= hi), (lo, hi, n)

    source.write_text("""
record Web { banner: Option<String> }
patch Edit for Web
record Input { changes: List<Edit>, flags: List<Option<Unit>> }
pub pure fn main(x: Input) -> Input { x }
""")
    for mode in ["input", "output"]:
        schema = json.loads(subprocess.check_output(
            [cli, "config", "schema", str(source), "--of", mode, "--strict"]
        ))
        Draft202012Validator.check_schema(schema)
        validator = Draft202012Validator(schema)
        for flags, valid in [([None, {"Some": None}], True), ([{"Some": 1}], False)]:
            value = {"changes": [{}, {"banner": None}, {"banner": "on"}], "flags": flags}
            assert validator.is_valid({"x": value} if mode == "input" else value) == valid
print("Map key intervals and strict input/output schemas passed")
