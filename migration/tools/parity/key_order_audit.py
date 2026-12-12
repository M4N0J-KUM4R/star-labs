#!/usr/bin/env python3
"""Which of the replay's remaining failures are key-order differences?

A key-order failure is one where the expected body and the actual body carry
the SAME keys with the SAME values and differ only in the order the keys are
written. The replay compares a body as text, so those cases fail even though
every value is right.

The report's per-case diff holds the two bodies as one `-` line and one `+`
line, so the two are read out of it and compared as JSON (order-insensitively)
and as text (order-sensitively).
"""

import json
import re
import sys

report = sys.argv[1]
text = open(report, encoding="utf-8").read()

sections = re.split(r"\n### ", text)[1:]
order_only = []
value_diff = []
other = []

for section in sections:
    name = section.split("\n", 1)[0].strip()
    block = section.split("```diff", 1)
    if len(block) < 2:
        other.append(name)
        continue
    diff = block[1].split("```", 1)[0]
    minus = [line[1:].strip() for line in diff.splitlines() if line.startswith("- ")]
    plus = [line[1:].strip() for line in diff.splitlines() if line.startswith("+ ")]
    if not minus or not plus or len(minus) != 1 or len(plus) != 1:
        other.append(name)
        continue
    expected, actual = minus[0], plus[0]
    try:
        same_values = json.loads(expected) == json.loads(actual)
    except json.JSONDecodeError:
        other.append(name)
        continue
    if same_values and expected != actual:
        order_only.append(name)
    else:
        value_diff.append(name)

print(f"the report holds {len(sections)} failing cases")
print()
print(f"key-ORDER differences (same keys, same values, other order): {len(order_only)}")
for name in order_only:
    print(f"  {name}")
print()
print(f"VALUE differences: {len(value_diff)}")
for name in value_diff:
    print(f"  {name}")
print()
print(f"other (headers, status, no single-line body): {len(other)}")
for name in other:
    print(f"  {name}")
