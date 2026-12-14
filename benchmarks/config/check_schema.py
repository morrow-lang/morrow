"""Cross-check complete machine inputs with an independent Draft 2020-12 validator.

Run from the checkout after cargo build --release.
uv run --no-project --with jsonschema python benchmarks/config/check_schema.py
"""

import json
import subprocess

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
print(f"{len(cases)} schema cross-checks passed")
