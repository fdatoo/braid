"""Run a command once per seed, with BRAID_SEED set for each invocation."""

import argparse
import os
import secrets
import subprocess
import sys
from pathlib import Path

FIXED_SEEDS = (0, 1, 42)


def seeds(fresh_count):
    yield from FIXED_SEEDS
    seen = set(FIXED_SEEDS)
    while len(seen) < len(FIXED_SEEDS) + fresh_count:
        seed = secrets.randbits(64)
        if seed not in seen:
            seen.add(seed)
            yield seed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, help="replay just this unsigned 64-bit seed")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if not args.command:
        parser.error("a command is required")

    if args.seed is None:
        try:
            fresh_count = int(os.environ.get("BRAID_FRESH_SEEDS", "3"))
        except ValueError:
            parser.error("BRAID_FRESH_SEEDS must be a nonnegative integer")
        if fresh_count < 0:
            parser.error("BRAID_FRESH_SEEDS must be a nonnegative integer")
        run_seeds = seeds(fresh_count)
    else:
        if not 0 <= args.seed < 2**64:
            parser.error("--seed must be an unsigned 64-bit integer")
        run_seeds = (args.seed,)

    for seed in run_seeds:
        print(f"DST seed: {seed}", file=sys.stderr, flush=True)
        try:
            status = subprocess.run(
                args.command, env=dict(os.environ, BRAID_SEED=str(seed))
            ).returncode
        except OSError as error:
            print(f"Could not start DST command: {error}", file=sys.stderr)
            return 1
        if status:
            message = f"DST failed with seed {seed}. Replay with `just replay {seed}`."
            print(message, file=sys.stderr)
            if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
                with Path(summary).open("a", encoding="utf-8") as output:
                    print(message, file=output)
            return status if status > 0 else 128 - status
    return 0


if __name__ == "__main__":
    sys.exit(main())
