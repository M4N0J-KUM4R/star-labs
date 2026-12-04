---
tags: [trap, enrollments, courses, parity]
---
# Trap: Canvas renders an enrollment's role from the ROLE RECORD, not from the enrollment's type

**Status: FIXED.** `crates/star-courses/src/lib.rs` reads the role name from
the `roles` row the enrollment points at, and `crates/star-permissions/src/check.rs`
resolves the permission kind from the same rule. A `StudentViewEnrollment`
carries the **StudentEnrollment** role, exactly as Canvas does.

**Why it mattered.** Canvas renders the role and the role id from the role
record (`lib/api/v1/course_json.rb:177-178`):

```ruby
role: enrollment.role.name,
role_id: enrollment.role.id,
```

and Canvas gives a student view the StudentEnrollment role
(`app/models/enrollment.rb:167`):

```ruby
role = Role.get_built_in_role("StudentEnrollment", root_account_id:) if enrollment_type == "StudentViewEnrollment"
```

The port rendered the role from the enrollment's **type** column instead. For a
teacher and for a student the type and the role name coincide
(`TeacherEnrollment`, `StudentEnrollment`), so the divergence was invisible. For a
**student view** they do not: the port answered

```
role:    "StudentViewEnrollment"      Canvas: "StudentEnrollment"
role_id: null                          Canvas: 43
```

and the permission layer agreed with the type, so a student view was treated as
an **observer** for every permission decision where Canvas treats it as a
**student**.

**The rule.** `role` and `role_id` come from the role record; the enrollment's
type is what the *type* field is derived from, not what the role is. Canvas'
`Enrollment#role_id` is filled from the role the type resolves to
(`app/models/enrollment.rb:106-107`, `ensure_role_id`).

**The role ids are per root account.** Canvas creates the built-in roles per root
account, so the oracle's parity account has `43 = StudentEnrollment` and
`44 = TeacherEnrollment` while the port's own `roles` table seeds `1..5`. A
`LEFT JOIN roles r ON r.id = e.role_id` therefore finds **nothing** for those
enrollments — which is why the port's fallback (`COALESCE(r.name, e.type, …)`)
was doing all the work. The replay seed must carry the ids the oracle's rows
hold.

**The replay seed is a dump, and a dump can be stale.** `tools/parity/replay-seed.json`
carried `role_id: null` for the two enrollments whose oracle rows hold `43`.
Check the oracle's own rows before trusting the dump:

```sh
docker exec canvas-boot-postgres-1 psql -U canvas -d canvas_production \
  -c "select id,user_id,type,role_id from enrollments order by id;"
```

**Related.** [[role-model-vs-canvas-role-overrides]], [[replay-fixture-rules]],
[[canvas-root-account]].
