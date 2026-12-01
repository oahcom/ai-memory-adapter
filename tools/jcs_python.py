#!/usr/bin/env python3

import json
import sys

import rfc8785


def reject_constant(value):
    raise ValueError(f"invalid JSON constant: {value}")


def reject_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate object key: {key!r}")
        result[key] = value
    return result


def canonicalize(line):
    value = json.loads(
        line.decode("utf-8"),
        object_pairs_hook=reject_duplicate_keys,
        parse_constant=reject_constant,
    )
    return rfc8785.dumps(value)


def main():
    try:
        for raw_line in sys.stdin.buffer:
            if not raw_line.strip():
                continue

            canonical = canonicalize(raw_line)
            sys.stdout.buffer.write(canonical)
            sys.stdout.buffer.write(b"\n")

        return 0
    except Exception as error:
        print(f"JCS error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
