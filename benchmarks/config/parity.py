"""Cross-check CLI images, profiles and diagnostics against a previous binary."""
import argparse
import subprocess
import tempfile
from pathlib import Path


def run(cli, *args):
    p = subprocess.run([cli, *args], capture_output=True, timeout=30)
    if p.returncode < 0:
        raise RuntimeError(f"{cli} crashed on {args}")
    return p.returncode, p.stdout, p.stderr


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    compiled = profiles = rejected = 0
    with tempfile.TemporaryDirectory() as tmp:
        image = Path(tmp) / "old.mrb"
        sources = sorted(Path("conformance").glob("*/*.mr"))
        recipe = Path("examples/recipes/packages.mr")
        for source in [*sources, recipe]:
            lib = ["--lib", "recipe=examples/recipes/recipe.mr"] if source == recipe else []
            if run(args.before, "fmt", source) != run(args.after, "fmt", source):
                raise ValueError(f"{source}: formatter outputs differ")
            old = run(args.before, "compile", "--json", *lib, source, "-o", image)
            original = image.read_bytes() if not old[0] else None
            image.unlink(missing_ok=True)
            new = run(args.after, "compile", "--json", *lib, source, "-o", image)
            if old != new:
                raise ValueError(f"{source}: compiler outputs differ: {old} vs {new}")
            if source == recipe and old[0]:
                raise ValueError(f"multi-module build failed: {old}")
            if original is None:
                rejected += 1
                continue
            if original != image.read_bytes():
                raise ValueError(f"{source}: bytecode differs")
            compiled += 1
            if source.parent.name in {"run", "limits"}:
                args_for_profile = ("profile", "--json", image)
                before = run(args.before, *args_for_profile)
                after = run(args.after, *args_for_profile)
                if before != after:
                    raise ValueError(f"{source}: profiles differ")
                profiles += int(before[0] == 0)
    machine = "examples/config/machine.mr"
    layers = [token for name in ("shared", "production", "atlas")
              for token in ("--layer", f"examples/config/{name}.json")]
    for command in [
        ["schema", machine, "--of", "input", "--strict"],
        ["schema", machine, "--of", "output", "--strict"],
        ["eval", machine, *layers],
        ["explain", machine, "machine.web.port", *layers, "--json"],
        ["explain", machine, "--output-path", "/firewall/1", *layers, "--json"],
        ["explain", machine, "--without-layer", layers[-1], *layers, "--json"],
    ]:
        old = run(args.before, "config", *command)
        new = run(args.after, "config", *command)
        if old[0] or old != new:
            raise ValueError(f"{command}: expected successful identical config output")
    if not compiled or not profiles or not rejected:
        raise ValueError("expected runnable and rejected cases, run from the project root")
    print(f"{compiled} identical images, {profiles} successful matching profiles, "
          f"{rejected} matching compile failures")


if __name__ == "__main__":
    main()
