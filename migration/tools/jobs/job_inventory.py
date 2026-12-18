#!/usr/bin/env python3
"""The job inventory of the pinned Canvas — the machine-checked list.

Canvas does not keep its background work in one directory. A job is:

* a `handle_asynchronously :method` declaration on a model
  (`app/models/content_export.rb:172`),
* a class method that delayed job runs through a `Delayed::PerformableMethod`
  (`app/models/sis_batch.rb:181`),
* a `delay` call on a model or a service object,
* a `Progress#process_job` call,
* a worker object that is enqueued on its own
  (`Delayed::Job.enqueue(DeliverWorker.new(message))`),
* a batch of jobs (`Delayed::Batch.serial_batch`),
* a periodic entry (`config/initializers/periodic_jobs.rb`),
* or a job a plugin adds.

The tag of a job is the name delayed job writes into the queue row: the class
of the object the job runs on and the method it runs (`Class#method` for an
instance, `Class.method` for a class), or the class of the worker object
itself. The target of a `process_job` call is often a local variable, so the
class is found by the method the job runs.

This tool reads the pinned Canvas tree and writes the inventory: for every job
it finds, where the job is defined, what enqueues it, what the job's options
are (priority, attempts, the failure hook, the strand) and whether the port
has it. The port side is read from the Rust sources, so the inventory cannot
drift away from the code that runs the jobs.

Two modes:

    python3 migration/tools/jobs/job_inventory.py extract --canvas <canvas-src>
    python3 migration/tools/jobs/job_inventory.py check

`extract` needs the Canvas tree (a checkout of the pinned commit). `check`
needs only this repository: it re-derives the port side of the committed
inventory from the Rust sources and fails when the two disagree. That is the
check CI runs, so a handler that is added, renamed or removed without the
inventory being updated fails the build.

The inventory is the discovery half of the jobs lane (JOB-01): one entry per
externally visible effect a background job can produce.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import sys
from dataclasses import dataclass, field
from typing import Iterable

from effects import JOB_EFFECTS, SCHEDULED_EFFECTS

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]

# The commit the inventory was extracted from. The pinned Canvas tree.
CANVAS_PIN = "1c9f0bb8013ed69c4f2efe11fd483025469b7e6c"

# Where the tool writes and reads the inventory.
INVENTORY_DIR = pathlib.Path(__file__).resolve().parent
INVENTORY_JSON = INVENTORY_DIR / "job-inventory.json"
INVENTORY_MD = INVENTORY_DIR / "job-inventory.md"

# The directories of the Canvas tree that hold job definitions and enqueue
# sites. The plugins are included: a plugin can add a job.
CANVAS_DIRS = ("app", "lib", "plugins", "gems", "config")

# Test fixtures are not jobs. A rubocop cop's spec holds Ruby that reads like
# a job but is never run by Canvas, so the directories that hold specs are
# left out.
SKIP_DIRS = frozenset({"spec", "spec_canvas", "specs", "test", "tests"})

RUBY_SUFFIXES = (".rb", ".rake")

# `handle_asynchronously :export, priority: ..., max_attempts: 1, ...`
HANDLE_ASYNCHRONOUS = re.compile(
    r"handle_asynchronously\s+(?::(?P<method>\w+)|[\"'](?P<method_str>\w+)[\"'])"
    r"(?P<options>[^\n]*)"
)

# `Delayed::Job.enqueue(work, ...)` with `Work.new(Klass, :method, ...)`
PERFORMABLE = re.compile(
    r"(?:Delayed::)?PerformableMethod\.new\(\s*(?P<klass>[A-Z][\w:]*)"
    r"\s*,\s*:(?P<method>\w+)"
)

# `SisBatch::Work.new(SisBatch, :process_all_for_account, ...)` — the work
# object of a class method. delayed job writes `Class.method` for a module and
# `Class#method` for an instance
# (`delayed/performable_method.rb:22-28`), so the tag of a class method has a
# dot in it.
WORK_NEW = re.compile(
    r"\bWork\.new\(\s*(?P<klass>[A-Z][\w:]*)\s*,\s*:(?P<method>\w+)"
)

# `Delayed::Job.enqueue(Delayed::PerformableMethod.new(...))` — the class
# method form.
CLASS_METHOD_JOB = re.compile(
    r"Delayed::Job\.enqueue\(\s*"
    r"(?:Delayed::)?PerformableMethod\.new\(\s*(?P<klass>[A-Z][\w:]*)"
    r"\s*,\s*:(?P<method>\w+)"
)

# `Delayed::Job.enqueue(worker, ...)` — the enqueue itself. The work object is
# read from the call's argument list, because a worker may be a class, a
# struct or a bare `new`.
ENQUEUE_CALL = re.compile(r"Delayed::Job\.enqueue\(")

# `Delayed::Batch.serial_batch { ... }` — a batch of jobs that runs one after
# the other. The tag is `Delayed::Batch.serial`
# (`delayed/batch.rb:12-16`).
BATCH_CALL = re.compile(r"Delayed::Batch\.serial_batch\b")

# `delay.priority: ... .deliver_later` and `delay(...)` calls. The receiver
# decides the tag: `self.delay.foo` is `Klass#foo`, `Klass.delay.foo` is
# `Klass.foo` and `thing.delay.foo` is `Thing#foo`.
DELAY_CALL = re.compile(
    r"(?P<receiver>[A-Za-z_@][\w:.]*)?\s*\.?\s*\bdelay\b"
    r"(?:\s*\([^()]*\))?\s*\.\s*(?P<method>\w+[?!]?)"
)

# `delay.priority(...).method(...)` — the chained form.
DELAY_PRIORITY = re.compile(r"\bdelay\.priority\b")

# `progress.process_job(context, :method, options)` — the call may be written
# over several lines, so the arguments are read from the statement.
PROCESS_JOB = re.compile(r"\.process_job\(")

# A constant path: `SisBatch`, `Course::Enrollment`.
CONST_PATH = re.compile(r"^[A-Z][\w]*(::[A-Z][\w]*)*$")

# `Account::BulkUpdate.new(@account, @current_user)` — the work object of a
# class that is instantiated at the enqueue site.
NEW_CALL = re.compile(r"^(?P<klass>[A-Z][\w]*(::[A-Z][\w]*)*)\.new\b")

# `Delayed::Periodic.cron "name", "crontab"`
PERIODIC_CRON = re.compile(
    r"Delayed::Periodic\.cron\s+\"(?P<name>[^\"]+)\"\s*,\s*\"(?P<cron>[^\"]+)\""
)

# A continuation line of a statement: an option name and its value.
OPTION_LINE = re.compile(r"^\s+[a-z_]+:\s")

# The pinned source of an effect: `canvas-src/<path>:<line>` or
# `canvas-src/<path>:<first>-<last>`.
#
# An effect entry is a PAIR — (the effect, the pinned source). A sentence that
# was split across the two halves leaves the second half in the source cell,
# and the markdown writer then emits a row with an extra column: the effect
# cell ends mid-sentence and the rest of it lands in the "effect source"
# column. The shape of the source is therefore checked, so a split sentence
# fails the check instead of quietly producing a broken table.
EFFECT_SOURCE = re.compile(r"^canvas-src/\S+:\d+(-\d+)?$")

# `class Foo` / `module Foo` at the left margin.
CLASS_DECL = re.compile(r"^(?P<indent>\s*)(?:class|module)\s+(?P<name>[A-Z][\w:]*)")

# `Switchman::Shard.class_eval do` — the body of the block is the body of
# the class, so the class is the owner of the lines inside it.
CLASS_EVAL = re.compile(
    r"^(?P<indent>\s*)(?P<klass>[A-Z][\w:]*(?:::[A-Z][\w]*)*)\.class_(?:eval|exec)\b"
)

# `def foo` / `def self.foo` — the method a job runs.
METHOD_DEF = re.compile(r"^\s*def\s+(?:self\.)?(?P<name>\w+[?!]?)")

# The options of a `handle_asynchronously` call.
OPTION_PRIORITY = re.compile(r"priority:\s*(?P<value>[\w:.]+)")
OPTION_MAX_ATTEMPTS = re.compile(r"max_attempts:\s*(?P<value>\d+)")
OPTION_ON_FAILURE = re.compile(r"on_permanent_failure:\s*(?P<value>[\w:!]+)")
OPTION_N_STRAND = re.compile(r"n_strand:\s*(?P<value>.+?)(?:,\s*\w+:|$)")
OPTION_STRAND = re.compile(r"strand:\s*(?P<value>.+?)(?:,\s*\w+:|$)")


@dataclass
class JobFact:
    """One job the pinned Canvas can run."""

    tag: str
    kind: str
    defined_at: str
    options: dict = field(default_factory=dict)
    enqueue_sites: list = field(default_factory=list)

    def as_dict(self) -> dict:
        effect, source = JOB_EFFECTS.get(self.tag, (None, None))
        return {
            "tag": self.tag,
            "kind": self.kind,
            "defined_at": self.defined_at,
            "options": self.options,
            "enqueue_sites": sorted(set(self.enqueue_sites)),
            "effect": effect,
            "effect_source": source,
            "effect_status": "described" if effect else "not_described",
        }


@dataclass
class ScheduledFact:
    """One periodic entry of the pinned Canvas."""

    name: str
    cron: str
    defined_at: str
    method: str

    def as_dict(self) -> dict:
        effect, source = SCHEDULED_EFFECTS.get(self.name, (None, None))
        return {
            "name": self.name,
            "cron": self.cron,
            "method": self.method,
            "defined_at": self.defined_at,
            "effect": effect,
            "effect_source": source,
            "effect_status": "described" if effect else "not_described",
        }


def ruby_files(canvas: pathlib.Path) -> Iterable[pathlib.Path]:
    for directory in CANVAS_DIRS:
        root = canvas / directory
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*")):
            if path.suffix not in RUBY_SUFFIXES or not path.is_file():
                continue
            if SKIP_DIRS.intersection(path.parts):
                continue
            yield path


def strip_comment(line: str) -> str:
    """The line without its Ruby comment.

    Canvas documents the job shapes in comments ("Rather than
    `obj.delay.long_method`, use `progress.process_job(...)`"), and a comment
    is not a job. The scanner tracks the quotes so a `#` inside a string is
    left alone, and `#{` interpolation is not a comment either.
    """
    out: list[str] = []
    quote: str | None = None
    index = 0
    while index < len(line):
        char = line[index]
        if quote is not None:
            out.append(char)
            if char == "\\" and index + 1 < len(line):
                out.append(line[index + 1])
                index += 2
                continue
            if char == quote:
                quote = None
        elif char in ("'", '"'):
            quote = char
            out.append(char)
        elif char == "#":
            if index + 1 < len(line) and line[index + 1] == "{":
                out.append(char)
            else:
                break
        else:
            out.append(char)
        index += 1
    return "".join(out)


def class_stack(lines: list[str], index: int) -> list[str]:
    """The classes and modules the line at `index` is in, outermost first.

    Canvas nests classes and modules inside each other (`Account::BulkUpdate`
    inside `Account`), so the enclosing class of a line is the whole stack,
    not the last declaration above it. The stack is closed again by the
    `end` of the class, so a class that ends before the line is not part of
    it. A class written on one line (`class Error < StandardError; end`)
    never joins the stack at all.
    """
    stack: list[tuple[str, int]] = []
    for line in lines[:index]:
        match = CLASS_DECL.match(line)
        if match:
            indent = len(line) - len(line.lstrip())
            while stack and stack[-1][1] >= indent:
                stack.pop()
            if not one_line_class(line):
                stack.append((match.group("name"), indent))
            continue
        evaluated = CLASS_EVAL.match(line)
        if evaluated:
            indent = len(line) - len(line.lstrip())
            while stack and stack[-1][1] >= indent:
                stack.pop()
            stack.append((evaluated.group("klass"), indent))
            continue
        stripped = line.strip()
        if stripped == "end" or stripped.startswith("end "):
            indent = len(line) - len(line.lstrip())
            # The innermost open block closes here.
            while stack and stack[-1][1] >= indent:
                stack.pop()
    return [name for name, _ in stack]


def one_line_class(line: str) -> bool:
    """True for a class written on one line, with its `end` on the same line."""
    tail = line.split(";", 1)[-1] if ";" in line else ""
    return bool(re.search(r"\bend\b", tail))


def class_names(canvas: pathlib.Path) -> tuple[dict[str, str], set[str]]:
    """The qualified name of every class, and the performable ones.

    A worker class is often written without its namespace
    (`DeliverWorker` inside `class MessageDispatcher`), and delayed job
    writes the qualified name as the tag. A worker is often a struct
    (`DeliverWorker = Struct.new(:message) do ... end`), which is a class
    without a `class` line.

    The second set holds the classes that inherit from
    `Delayed::PerformableMethod`: the tag of such a job is the class of the
    *target* and the method it runs, so the class of the work object does
    not name the job.
    """
    names: dict[str, str] = {}
    performables: set[str] = set()
    struct = re.compile(r"^(?P<indent>\s*)(?P<name>[A-Z][\w]*)\s*=\s*Struct\.new")
    for path in ruby_files(canvas):
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        stack: list[tuple[str, int]] = []
        for line in lines:
            match = CLASS_DECL.match(line)
            if match:
                indent = len(line) - len(line.lstrip())
                while stack and stack[-1][1] >= indent:
                    stack.pop()
                if one_line_class(line):
                    continue
                qualified = "::".join([name for name, _ in stack] + [match.group("name")])
                names.setdefault(match.group("name"), qualified)
                if "Delayed::PerformableMethod" in line:
                    performables.add(qualified)
                stack.append((match.group("name"), indent))
                continue
            evaluated = CLASS_EVAL.match(line)
            if evaluated:
                indent = len(line) - len(line.lstrip())
                while stack and stack[-1][1] >= indent:
                    stack.pop()
                stack.append((evaluated.group("klass"), indent))
                continue
            found = struct.match(line)
            if found:
                indent = len(line) - len(line.lstrip())
                qualified = "::".join([name for name, _ in stack] + [found.group("name")])
                names.setdefault(found.group("name"), qualified)
                continue
            stripped = line.strip()
            if stripped == "end" or stripped.startswith("end "):
                indent = len(line) - len(line.lstrip())
                while stack and stack[-1][1] >= indent:
                    stack.pop()
    return names, performables


def class_at(lines: list[str], index: int) -> str:
    """The class or module the line at `index` is in."""
    stack = class_stack(lines, index)
    return stack[-1] if stack else ""


def enclosing_class(lines: list[str], index: int) -> str:
    """The qualified class of the line at `index`."""
    return "::".join(class_stack(lines, index))


def call_arguments(lines: list[str], index: int, column: int | None = None) -> list[str]:
    """The arguments of the call that opens on the line.

    The call may be written over several lines, so the arguments are read
    until the parenthesis closes, and they are split at the commas that are
    not inside a bracket of their own. `column` is where the opening
    parenthesis is on the first line.
    """
    text: list[str] = []
    depth = 0
    for offset, line in enumerate(lines[index:]):
        start = column if offset == 0 and column is not None else 0
        for char in line[start:]:
            if char in "([{":
                depth += 1
                if depth == 1:
                    continue
            elif char in ")]}":
                depth -= 1
                if depth == 0:
                    return split_arguments(text)
            text.append(char)
        text.append(" ")
    return split_arguments(text)


def split_arguments(text: list[str]) -> list[str]:
    """The arguments of a call, split at the top level commas."""
    out: list[str] = []
    depth = 0
    current = ""
    for char in text:
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
        if char == "," and depth == 0:
            out.append(current.strip())
            current = ""
        else:
            current += char
    if current.strip():
        out.append(current.strip())
    return out


def symbol_of(argument: str) -> str:
    """The method name of an argument that is a symbol, or an empty string."""
    match = re.match(r"^:(\w+[?!]?)", argument.strip())
    return match.group(1) if match else ""


def method_index(canvas: pathlib.Path) -> dict[str, set[str]]:
    """The classes that define each method.

    A job's tag names the class that owns the method it runs, so the class is
    found by the method itself: `progress.process_job(@course,
    :sync_homeroom_enrollments)` runs `Course#sync_homeroom_enrollments`,
    and the only class that defines that method is `Course`.
    """
    index: dict[str, set[str]] = {}
    for path in ruby_files(canvas):
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        stack: list[tuple[str, int]] = []
        for line in lines:
            match = CLASS_DECL.match(line)
            if match:
                indent = len(line) - len(line.lstrip())
                while stack and stack[-1][1] >= indent:
                    stack.pop()
                if not one_line_class(line):
                    stack.append((match.group("name"), indent))
                continue
            evaluated = CLASS_EVAL.match(line)
            if evaluated:
                indent = len(line) - len(line.lstrip())
                while stack and stack[-1][1] >= indent:
                    stack.pop()
                stack.append((evaluated.group("klass"), indent))
                continue
            stripped = line.strip()
            if stripped == "end" or stripped.startswith("end "):
                indent = len(line) - len(line.lstrip())
                while stack and stack[-1][1] >= indent:
                    stack.pop()
                continue
            definition = METHOD_DEF.match(line)
            if not definition:
                continue
            owner = "::".join(name for name, _ in stack) or None
            index.setdefault(definition.group("name"), set()).add(owner)
    return index


def owning_classes(method: str, index: dict[str, set[str]]) -> set[str]:
    """The classes that define `method`."""
    return {owner for owner in index.get(method, set()) if owner}


def resolve_target(
    target: str,
    method: str,
    owner: str,
    index: dict[str, set[str]],
    lines: list[str] | None = None,
    index_line: int = 0,
) -> str | None:
    """The class of the object a job runs its method on.

    `owner` is the class the enqueue site is written in; it is the answer
    when the target is `self`. A target that is a constant names its class.
    A target that is a local variable or an instance variable is resolved by
    the method the job runs, because the class that defines it is the class
    the job runs on.
    """
    target = target.strip()
    if not target:
        return None
    if target in ("self", "self.class"):
        return owner or None
    match = NEW_CALL.match(target)
    if match:
        return match.group("klass")
    if CONST_PATH.match(target):
        return target
    # `BroadcastPolicy.notifier` — the receiver is a method of a class.
    if "." in target:
        target = target.rsplit(".", 1)[-1]
    owners = owning_classes(method, index)
    if len(owners) == 1:
        return owners.pop()
    if lines is not None:
        if re.search(
            rf"(?:^|\n)\s*{re.escape(target)}\s*=\s*new\s*\(", "\n".join(lines[:index_line])
        ):
            # `imp = new(...)` — a new instance of the class the call is
            # written in.
            return owner or None
        assigned = assigned_class(lines, index_line, target, owners)
        if assigned:
            return assigned
    # `@current_user_submission` is a `Submission`, and `account` is an
    # `Account`: the variable names the class it holds.
    word = target.lstrip("@").split("_")[-1]
    for candidate in owners:
        if candidate.rsplit("::", 1)[-1].lower() == word.lower():
            return candidate
    if target.startswith("@"):
        return "::".join(part.capitalize() for part in target[1:].split("_"))
    if word:
        return word.capitalize()
    return None


def assigned_class(
    lines: list[str],
    index_line: int,
    variable: str,
    owners: set[str] = frozenset(),
) -> str | None:
    """The class a local variable holds, from the assignment above the call.

    `worker = SubmitWorker.new(...)` names the class of `worker`, and
    `report = @context.course_reports.create(...)` names it through the
    association: the association `course_reports` is the `CourseReport`
    model.
    """
    pattern = re.compile(
        rf"(?:^|\n)\s*{re.escape(variable)}\s*=\s*(?P<klass>[A-Z][\w:]*(?:::[A-Z][\w]*)*)\.new\b"
    )
    for line in lines[:index_line]:
        match = pattern.search(line)
        if match:
            return match.group("klass")
    association = re.compile(rf"(?:^|\n)\s*{re.escape(variable)}\s*=\s*(?P<chain>[^\n]*)")
    for line in lines[:index_line]:
        match = association.search(line)
        if not match:
            continue
        # The model is the association the chain ends with:
        # `@context.course_reports.create(...)` is a `CourseReport`.
        for segment in re.findall(r"\.(\w+)", match.group("chain")):
            if segment in ("create", "find", "build", "active", "by_recency"):
                continue
            name = segment[:-1] if segment.endswith("s") else segment
            candidate = "".join(part.capitalize() for part in name.split("_"))
            if candidate in owners:
                return candidate
    # The class may be written on the line above the `new`:
    #   SubmitWorker
    #     .new(attachment.id, ...)
    for number in range(index_line - 1, max(-1, index_line - 12), -1):
        candidate = lines[number].strip()
        if CONST_PATH.match(candidate) and number + 1 < len(lines) and ".new" in lines[number + 1]:
            return candidate
    return None


def delay_call(lines: list[str], index_line: int) -> tuple[str, str] | None:
    """The receiver and the method of a `delay` call.

    Canvas writes the call over two lines when it has options:
    `MediaObject.delay(run_at: ...)` and `.refresh_media_files(...)` on the
    next line, so the method is looked for on the lines below as well.
    """
    line = strip_comment(lines[index_line])
    match = DELAY_CALL.search(line)
    if match:
        return (match.group("receiver") or "").strip(), match.group("method")
    if not re.search(r"\bdelay\b\s*(\(|$)", line):
        return None
    for number in range(index_line + 1, min(len(lines), index_line + 4)):
        following = strip_comment(lines[number]).strip()
        found = re.match(r"^\.\s*(?P<method>\w+[?!]?)", following)
        if found:
            receiver = re.search(r"(?P<receiver>[A-Za-z_@][\w:.]*)\s*\.\s*delay\b", line)
            return (receiver.group("receiver") if receiver else ""), found.group("method")
        if following and not following.startswith("."):
            break
    return None


def statement_options(lines: list[str], index: int, first: str) -> str:
    """The options of a statement that may continue on the lines below.

    Canvas writes the options of `handle_asynchronously` under the call, one
    per line, indented. The continuation lines are the ones that start with
    an option name.
    """
    parts = [first]
    for line in lines[index + 1 :]:
        if not OPTION_LINE.match(line):
            break
        parts.append(line.strip())
    return " ".join(parts)


def options_of(text: str) -> dict:
    options: dict = {}
    priority = OPTION_PRIORITY.search(text)
    if priority:
        options["priority"] = priority.group("value")
    attempts = OPTION_MAX_ATTEMPTS.search(text)
    if attempts:
        options["max_attempts"] = int(attempts.group("value"))
    failure = OPTION_ON_FAILURE.search(text)
    if failure:
        options["on_permanent_failure"] = failure.group("value")
    strand = OPTION_N_STRAND.search(text) or OPTION_STRAND.search(text)
    if strand:
        options["strand"] = strand.group("value").strip().rstrip(",")
    return options


# The kinds, from the shape that declares a job to the shape that only
# enqueues it.
KIND_RANK = {
    "handle_asynchronously": 0,
    "class_method": 1,
    "performable_method": 1,
    "worker": 1,
    "batch": 1,
    "progress_process_job": 2,
    "delay": 3,
    "dynamic_dispatch": 4,
}


def extract(canvas: pathlib.Path) -> tuple[list[JobFact], list[ScheduledFact]]:
    """Read the pinned Canvas tree and return its jobs and its schedule."""
    jobs: dict[str, JobFact] = {}
    scheduled: list[ScheduledFact] = []
    index = method_index(canvas)
    names, performables = class_names(canvas)

    def record(tag: str, kind: str, where: str, site: bool = True) -> JobFact:
        fact = jobs.get(tag)
        if fact is None:
            fact = JobFact(tag=tag, kind=kind, defined_at=where)
            jobs[tag] = fact
        elif KIND_RANK[kind] < KIND_RANK[fact.kind]:
            # A job can be reached by more than one shape: a model that
            # declares `handle_asynchronously` is also delayed by a `delay`
            # call. The kind names the shape that declares it.
            fact.kind = kind
        if site:
            fact.enqueue_sites.append(where)
        return fact

    for path in ruby_files(canvas):
        relative = path.relative_to(canvas).as_posix()
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue

        for index_line, raw_line in enumerate(lines):
            number = index_line + 1
            where = f"{relative}:{number}"
            line = strip_comment(raw_line)
            if not line.strip():
                continue
            owner = enclosing_class(lines, index_line)

            match = HANDLE_ASYNCHRONOUS.search(line)
            if match:
                method = match.group("method") or match.group("method_str")
                name = class_at(lines, index_line)
                if name and method:
                    fact = record(f"{name}#{method}", "handle_asynchronously", where, site=False)
                    # The options often sit on the lines below the call:
                    #   handle_asynchronously :run_report,
                    #                     priority: Delayed::LOW_PRIORITY,
                    fact.options.update(options_of(statement_options(lines, index_line, match.group("options") or "")))

            match = WORK_NEW.search(line)
            if match:
                record(f"{match.group('klass')}.{match.group('method')}", "class_method", where, site=False)

            match = CLASS_METHOD_JOB.search(line)
            if match:
                record(f"{match.group('klass')}.{match.group('method')}", "class_method", where, site=False)

            match = PERFORMABLE.search(line)
            if match:
                record(f"{match.group('klass')}#{match.group('method')}", "performable_method", where, site=False)

            if PROCESS_JOB.search(line):
                column = line.find("(", line.find(".process_job"))
                arguments = call_arguments(lines, index_line, column)
                method = ""
                for argument in arguments[1:]:
                    method = symbol_of(argument)
                    if method:
                        break
                target = arguments[0] if arguments else ""
                if method:
                    klass = resolve_target(target, method, owner, index, lines, index_line)
                    if klass:
                        record(f"{klass}#{method}", "progress_process_job", where)
                    else:
                        record(f"{owner or '?'}#<dynamic>", "dynamic_dispatch", where)

            if ENQUEUE_CALL.search(line):
                column = line.find("(", line.find("Delayed::Job.enqueue"))
                arguments = call_arguments(lines, index_line, column)
                work = arguments[0] if arguments else ""
                # `new(self, :method, ...)` is a `Delayed::PerformableMethod`:
                # the job runs the method on the class it is written in.
                if re.match(r"^new\s*\(", work):
                    # `new(self, :method, ...)` is a
                    # `Delayed::PerformableMethod`: the job runs the method
                    # on the class it is written in.
                    found = re.search(r":(?P<method>\w+[?!]?)", work)
                    method = found.group("method") if found else ""
                    if method:
                        record(f"{owner or '?'}#{method}", "performable_method", where)
                    elif owner:
                        # `new(content_migration.id)` — the work object is an
                        # instance of the class the call is written in, so
                        # the tag is that class.
                        record(owner, "worker", where)
                    continue
                # A worker object: delayed job writes the class of the object
                # as the tag (`delayed/backend/base.rb:290-291`).
                match = NEW_CALL.match(work)
                if match:
                    name = match.group("klass")
                    qualified = names.get(name, name)
                    if qualified in performables:
                        # A `Delayed::PerformableMethod` runs the method on
                        # its target, so the tag names the target's class
                        # and the method, not the work object.
                        record(f"{owner or '?'}#<dynamic>", "dynamic_dispatch", where)
                    else:
                        record(qualified, "worker", where)
                elif re.match(r"^[a-z_]\w*$", work):
                    # The worker is a local variable: the class it holds is
                    # found in the assignment above the call.
                    assigned = assigned_class(lines, index_line, work)
                    if assigned:
                        qualified = names.get(assigned, assigned)
                        if qualified in performables:
                            record(f"{owner or '?'}#<dynamic>", "dynamic_dispatch", where)
                        else:
                            record(qualified, "worker", where)
                    else:
                        record(f"{owner or '?'}#<dynamic>", "dynamic_dispatch", where)
                elif work:
                    # `worker_class.new(id)` — the class is looked up at run
                    # time from the plugin's settings.
                    record(f"{owner or '?'}#<dynamic>", "dynamic_dispatch", where)

            if BATCH_CALL.search(line):
                record("Delayed::Batch.serial", "batch", where)

            delayed = delay_call(lines, index_line)
            if delayed and not DELAY_PRIORITY.search(line):
                receiver, method = delayed
                receiver = receiver.rstrip(".")
                if method in ("send", "__send__"):
                    # `delay(...).__send__(method)` — the method is a
                    # runtime argument, so the tag is only known when the
                    # job runs.
                    record(f"{owner or '?'}#<dynamic>", "dynamic_dispatch", where)
                    continue
                if not receiver or receiver == "self":
                    klass = owner
                    separator = "#"
                elif receiver == "new":
                    # `new.delay.foo` — the job runs on a new instance of
                    # the class the call is written in.
                    klass = owner
                    separator = "#"
                elif CONST_PATH.match(receiver):
                    # `Enrollment.delay.foo` — the receiver is the class
                    # itself, and delayed job writes `Class.foo` for a
                    # module (`delayed/performable_method.rb:28-34`).
                    klass = receiver
                    separator = "."
                else:
                    klass = resolve_target(receiver, method, owner, index, lines, index_line)
                    separator = "#"
                if klass:
                    record(f"{klass}{separator}{method}", "delay", where)

            match = PERIODIC_CRON.search(line)
            if match:
                scheduled.append(
                    ScheduledFact(
                        name=match.group("name"),
                        cron=match.group("cron"),
                        method=match.group("name"),
                        defined_at=where,
                    )
                )

    # An `handle_asynchronously` declaration is also the place the job is
    # enqueued from: the declaration is what makes the method a job.
    for fact in jobs.values():
        if fact.kind == "handle_asynchronously" and not fact.enqueue_sites:
            fact.enqueue_sites.append(fact.defined_at)

    return sorted(jobs.values(), key=lambda fact: fact.tag), scheduled


# ---------------------------------------------------------------------------
# The port side
# ---------------------------------------------------------------------------

HANDLERS_RS = REPO_ROOT / "migration/crates/star-worker/src/handlers.rs"

# The dispatch arms of the handler registry.
DISPATCH_ARM = re.compile(r'"(?P<tag>[^"]+)"\s*=>\s*(?P<call>[^,]+),')

# The `not_implemented` arms.
NOT_IMPLEMENTED_ARM = re.compile(r'"(?P<tag>[^"]+)"\s*=>\s*\{?')

# The enqueue sites of the port: the tags the port writes into a queue row.
PORT_ENQUEUE = re.compile(r"'(?P<tag>[A-Za-z_][\w.]*#[\w.]+)'")
PORT_TAG_CONST = re.compile(r'pub const (?P<name>\w+): &str = "(?P<tag>[^"]+)"')


def port_handlers() -> dict:
    """The tags the port's handler registry knows, and what it does with them."""
    text = HANDLERS_RS.read_text(encoding="utf-8")

    dispatch_start = text.find("pub async fn dispatch")
    dispatch_end = text.find("\n}", dispatch_start)
    dispatch = text[dispatch_start:dispatch_end] if dispatch_start >= 0 else ""

    implemented = {}
    for match in DISPATCH_ARM.finditer(dispatch):
        call = match.group("call")
        if "not_implemented" in call:
            continue
        implemented[match.group("tag")] = call.strip()

    not_implemented = set()
    start = text.find("pub fn not_implemented")
    if start >= 0:
        end = text.find("\n}", start)
        block = text[start:end] if end > 0 else text[start:]
        for match in NOT_IMPLEMENTED_ARM.finditer(block):
            not_implemented.add(match.group("tag"))

    return {"implemented": implemented, "not_implemented": sorted(not_implemented)}


def port_enqueued_tags() -> dict:
    """The tags the port writes into a queue row, and where it writes them."""
    found: dict[str, list[str]] = {}
    crates = REPO_ROOT / "migration/crates"
    for path in sorted(crates.glob("*/src/**/*.rs")):
        relative = path.relative_to(REPO_ROOT).as_posix()
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        for match in PORT_ENQUEUE.finditer(text):
            tag = match.group("tag")
            found.setdefault(tag, []).append(relative)
        for match in PORT_TAG_CONST.finditer(text):
            tag = match.group("tag")
            found.setdefault(tag, []).append(relative)
    return found


def port_status(tag: str, handlers: dict, enqueued: dict) -> dict:
    """What the port has for one job tag."""
    if tag in handlers["implemented"]:
        status = "implemented"
    elif tag in handlers["not_implemented"]:
        status = "not_implemented"
    elif tag in enqueued:
        status = "queued_only"
    else:
        status = "absent"
    return {
        "status": status,
        "handler": handlers["implemented"].get(tag),
        "enqueued_by": sorted(set(enqueued.get(tag, []))),
    }


# ---------------------------------------------------------------------------
# The inventory
# ---------------------------------------------------------------------------


def build(canvas: pathlib.Path) -> dict:
    jobs, scheduled = extract(canvas)
    handlers = port_handlers()
    enqueued = port_enqueued_tags()

    entries = []
    for fact in jobs:
        entry = fact.as_dict()
        entry["port"] = port_status(fact.tag, handlers, enqueued)
        entries.append(entry)

    # The tags the port knows that the pinned Canvas does not name — the port
    # invented a tag, or Canvas renamed one. They are listed so the gap is
    # visible.
    canvas_tags = {fact.tag for fact in jobs}
    extra = []
    for tag in sorted(set(handlers["implemented"]) | set(handlers["not_implemented"])):
        if tag in canvas_tags:
            continue
        extra.append({"tag": tag, "port": port_status(tag, handlers, enqueued)})

    return {
        "canvas_pin": CANVAS_PIN,
        "jobs": entries,
        "scheduled": [fact.as_dict() for fact in scheduled],
        "port_only_tags": extra,
        "port_handlers": handlers,
    }


def cell(value: str) -> str:
    """A markdown table cell: a pipe inside the text would end the cell."""
    return value.replace("|", "\\|")


def render_markdown(inventory: dict) -> str:
    lines = [
        "# The job inventory of the pinned Canvas",
        "",
        f"Canvas commit `{inventory['canvas_pin']}`.",
        "",
        "Generated by `migration/tools/jobs/job_inventory.py` — re-run it with",
        "`python3 migration/tools/jobs/job_inventory.py extract --canvas <canvas-src>`.",
        "The `check` mode compares the port side of this file with the Rust",
        "sources and fails when the two disagree.",
        "",
        "Every entry names the **externally visible effect** the job produces",
        "and the pinned source line that produces it. A queued row in",
        "`delayed_jobs` is not an effect: it is the record that the work is",
        "pending.",
        "",
        "| job | kind | defined at | enqueued from | effect | effect source | port |",
        "|---|---|---|---|---|---|---|",
    ]
    for entry in inventory["jobs"]:
        enqueued = "<br>".join(entry["enqueue_sites"]) or "—"
        lines.append(
            "| `{tag}` | {kind} | `{where}` | {enqueued} | {effect} | `{source}` | **{status}** |".format(
                tag=entry["tag"],
                kind=entry["kind"],
                where=cell(entry["defined_at"]),
                enqueued=enqueued,
                effect=cell(entry["effect"] or "—"),
                source=cell(entry["effect_source"] or "—"),
                status=entry["port"]["status"],
            )
        )
    lines.append("")
    lines.append("## The periodic schedule")
    lines.append("")
    lines.append("| entry | cron | defined at | effect | effect source |")
    lines.append("|---|---|---|---|---|")
    for entry in inventory["scheduled"]:
        lines.append(
            f"| `{entry['name']}` | `{entry['cron']}` | `{cell(entry['defined_at'])}` | "
            f"{cell(entry['effect'] or '—')} | `{cell(entry['effect_source'] or '—')}` |"
        )
    lines.append("")
    lines.append("## Tags the port has that the pinned Canvas does not name")
    lines.append("")
    if inventory["port_only_tags"]:
        for entry in inventory["port_only_tags"]:
            lines.append(f"- `{entry['tag']}` — {entry['port']['status']}")
    else:
        lines.append("None.")
    lines.append("")
    return "\n".join(lines)


def check() -> int:
    """Compare the committed inventory with the port's Rust sources."""
    if not INVENTORY_JSON.exists():
        print(f"::error::the inventory {INVENTORY_JSON} is missing")
        return 1
    committed = json.loads(INVENTORY_JSON.read_text(encoding="utf-8"))

    handlers = port_handlers()
    enqueued = port_enqueued_tags()
    problems: list[str] = []

    for entry in committed["jobs"]:
        expected = port_status(entry["tag"], handlers, enqueued)
        if expected != entry["port"]:
            problems.append(
                f"{entry['tag']}: the inventory says {entry['port']} and the port says {expected}"
            )

    # A tag the port has that the pinned Canvas does not name is a finding:
    # the port invented a tag, or Canvas renamed one. The inventory records
    # them, so a NEW one fails the check.
    canvas_tags = {entry["tag"] for entry in committed["jobs"]}
    recorded = {entry["tag"] for entry in committed["port_only_tags"]}
    port_only = set(handlers["implemented"]) | set(handlers["not_implemented"])
    for tag in sorted(port_only - canvas_tags):
        if tag not in recorded:
            problems.append(
                f"{tag}: the port's handler registry has a tag the inventory does not list"
            )
    for tag in sorted(recorded - port_only):
        problems.append(
            f"{tag}: the inventory lists a port-only tag the handler registry does not have"
        )

    # The committed snapshot of the handler registry must be the one the
    # sources produce. The checks above compare the *per job* port status,
    # so a hand-patched entry that leaves the snapshot stale passes them
    # all: the snapshot is compared here, so it cannot drift quietly.
    if committed.get("port_handlers") != handlers:
        problems.append(
            "the committed port_handlers block is not the one the Rust sources produce"
        )

    # Every entry names the effect it produces. An entry without one is a
    # discovery that was not finished, and the inventory must not pretend it
    # was.
    for entry in committed["jobs"]:
        if not entry.get("effect"):
            problems.append(f"{entry['tag']}: the inventory does not name the effect of the job")
    for entry in committed["scheduled"]:
        if not entry.get("effect"):
            problems.append(f"{entry['name']}: the inventory does not name the effect of the entry")

    # Every effect names the pinned source that produces it. A source that is
    # not a `canvas-src/<path>:<lines>` reference means the effect sentence was
    # split across the two halves of the entry and the table cell is broken.
    for entry in committed["jobs"]:
        source = entry.get("effect_source")
        if entry.get("effect") and not (source and EFFECT_SOURCE.match(source)):
            problems.append(
                f"{entry['tag']}: the effect source {source!r} is not a pinned "
                f"`canvas-src/<path>:<lines>` reference"
            )
    for entry in committed["scheduled"]:
        source = entry.get("effect_source")
        if entry.get("effect") and not (source and EFFECT_SOURCE.match(source)):
            problems.append(
                f"{entry['name']}: the effect source {source!r} is not a pinned "
                f"`canvas-src/<path>:<lines>` reference"
            )

    if problems:
        print("::error::the job inventory does not match the port's job surface")
        for problem in problems:
            print(f"  - {problem}")
        print("  re-run: python3 migration/tools/jobs/job_inventory.py extract --canvas <canvas-src>")
        return 1

    print(
        f"the job inventory matches the port's job surface: "
        f"{len(committed['jobs'])} jobs, {len(committed['scheduled'])} periodic entries"
    )
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    extract_parser = sub.add_parser("extract", help="read a Canvas tree and write the inventory")
    extract_parser.add_argument(
        "--canvas",
        required=True,
        type=pathlib.Path,
        help="the pinned Canvas checkout",
    )

    sub.add_parser("check", help="compare the committed inventory with the port")

    args = parser.parse_args()

    if args.command == "extract":
        if not args.canvas.is_dir():
            print(f"::error::{args.canvas} is not a directory")
            return 1
        inventory = build(args.canvas)
        INVENTORY_JSON.write_text(
            json.dumps(inventory, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        INVENTORY_MD.write_text(render_markdown(inventory), encoding="utf-8")
        print(
            f"wrote {INVENTORY_JSON} and {INVENTORY_MD}: "
            f"{len(inventory['jobs'])} jobs, {len(inventory['scheduled'])} periodic entries"
        )
        return 0

    return check()


if __name__ == "__main__":
    sys.exit(main())
