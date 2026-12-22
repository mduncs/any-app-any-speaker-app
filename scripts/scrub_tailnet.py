#!/usr/bin/env python3
"""Replace this tailnet's real addresses and user ids in the named files with placeholders.

    python3 scripts/scrub_tailnet.py <file>...

Values come from `tailscale status --json` at run time (see public_leaks.py), so none is
written here. Addresses become 100.64.1.N and user ids 100000000000000N, numbered by the
sorted real values, so one run and the next give the same placeholder for the same value.
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from public_leaks import identity_values  # noqa: E402


def mapping():
    values = identity_values()
    addresses = sorted({v for k, v in values if k == "tailnet address" and v.count(".") == 3})
    users = sorted({v for k, v in values if k == "tailnet user id" and v.isdigit()})
    out = {a: f"100.64.1.{i + 1}" for i, a in enumerate(addresses)}
    out.update({u: str(1000000000000000 + i + 1) for i, u in enumerate(users)})
    return out


def main():
    swaps = mapping()
    for name in sys.argv[1:]:
        path = Path(name)
        text = path.read_bytes().decode("utf-8")
        new = text
        # Longest first, so one value can't clip a longer one.
        for real in sorted(swaps, key=len, reverse=True):
            new = new.replace(real, swaps[real])
        if new != text:
            path.write_bytes(new.encode("utf-8"))
            print(f"scrubbed {name}")


if __name__ == "__main__":
    main()
