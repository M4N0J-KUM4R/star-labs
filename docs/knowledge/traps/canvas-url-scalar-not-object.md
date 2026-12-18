---
tags: [trap, graphql, schema]
---
# Trap: Canvas' `Url` and `DateTime` are SCALARS — a wrapper object breaks every document that selects one

**Status: FIXED.** `crates/star-graphql/src/graphql_enums_inputs.rs` declares `Url` as an
async-graphql **scalar** (`#[Scalar] impl ScalarType for URL`), so a url answers as the string
Canvas returns.

**Why it mattered.** The port declared `Url` as a wrapper object (`{ text }`), documented as a
deviation of the same class as `DateTime`. Canvas declares both as **scalars**
(`Types::UrlType`), so the frontend selects a url without a selection of subfields:

```graphql
fragment File on File {
  thumbnailUrl
  url
}
```

A scalar that is really an object is not merely the wrong shape — it makes the document
**invalid**, and GraphQL rejects the whole operation:

```
Field "url" of type "Url" must have a selection of subfields
```

Canvas' own student-assignment document selects nine of them (`url`, `iconUrl`,
`ltiLaunchUrl`, `thumbnailUrl`, `submissionPreviewUrl`), so `GetStudentAssignment` could not be
answered at all.

**The rule.** A field whose Canvas type is a scalar must be a scalar in the port too. The
wrapper-object habit hides itself until a document selects the field bare, and then it fails
every operation that does — not one.

**The port also contradicted itself.** `ExternalTool.url` was already a plain string, while
`Submission.url` and the draft's urls were objects. The schema's `Url` type is the ONE place
that decides this, so it has to be right there.

**The name does not change.** async-graphql's `PascalCase` renaming turns the Rust `URL` into
the schema's `Url` for an object and for a scalar alike, so making it a scalar changes the
kind, not the name.

**Related.** [[canvas-enrollment-role-record]], [[recording-compared-only-with-itself]],
[[graphql-manifest-verdict]].
