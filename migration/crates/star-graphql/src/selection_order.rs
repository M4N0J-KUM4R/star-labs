//! Put an answer's object keys in the QUERY's selection order.
//!
//! Canvas' GraphQL answers the fields of an object in the order the query
//! selects them (graphql-ruby keeps the selection set's order), and the
//! parity corpus compares the answer BYTE FOR BYTE, so the key order is part
//! of the contract.
//!
//! async-graphql resolves the fields of an object CONCURRENTLY and writes
//! them in the order they COMPLETE (`FuturesUnordered` in
//! `resolver_utils/container.rs`), so a field that waits for the database
//! lands after the fields that did not: the port answered
//! `name, _id, avatarUrl, pronouns, loginId, sisId` where Canvas answers
//! `name, _id, sisId, avatarUrl, pronouns, loginId`.
//!
//! The reorder puts every object of the answer back in the order the query
//! asks for, so the answer is the same TEXT Canvas writes.

use std::collections::HashMap;

use async_graphql::parser::types::{
    DocumentOperations, ExecutableDocument, FragmentDefinition, OperationDefinition, Selection,
    SelectionSet,
};
use async_graphql::{Name, Value};

/// The fragments a document declares, by name.
type Fragments = HashMap<Name, async_graphql::parser::Positioned<FragmentDefinition>>;

/// Reorder the answer's objects into the query's selection order.
///
/// A query the port cannot parse, or an operation it cannot name, leaves the
/// answer as it is: the reorder is a presentation fix, never a change of
/// what the answer says.
pub(crate) fn apply(document: &str, operation_name: Option<&str>, data: &mut Value) {
    let Ok(parsed) = async_graphql::parser::parse_query(document) else {
        return;
    };
    let Some(operation) = pick_operation(&parsed, operation_name) else {
        return;
    };
    order_value(data, &operation.selection_set.node, &parsed.fragments);
}

/// The operation the request names, or the only one the document has.
fn pick_operation<'a>(
    document: &'a ExecutableDocument,
    operation_name: Option<&str>,
) -> Option<&'a OperationDefinition> {
    match &document.operations {
        DocumentOperations::Single(operation) => Some(&operation.node),
        DocumentOperations::Multiple(operations) => {
            match operation_name {
                Some(name) => operations
                    .iter()
                    .find(|(candidate, _)| candidate.as_str() == name)
                    .map(|(_, operation)| &operation.node),
                // The document names ONE operation and the request names
                // none: that operation is the one — the same rule
                // async-graphql applies when it executes the request. A
                // document with a NAMED operation parses into `Multiple`
                // even when it holds only one, so this is the case the
                // pinned frontend documents take.
                None if operations.len() == 1 => {
                    operations.values().next().map(|operation| &operation.node)
                }
                None => None,
            }
        }
    }
}

/// The fields a selection set selects, in the order it selects them.
///
/// A fragment spread and an inline fragment contribute the fields they
/// select, at the place they are spread — the same order Canvas answers
/// them in.
fn selected_fields(set: &SelectionSet, fragments: &Fragments) -> Vec<(Name, SelectionSet)> {
    let mut out = Vec::new();
    for item in &set.items {
        match &item.node {
            Selection::Field(field) => {
                out.push((
                    field.node.response_key().node.clone(),
                    field.node.selection_set.node.clone(),
                ));
            }
            Selection::InlineFragment(fragment) => {
                out.extend(selected_fields(
                    &fragment.node.selection_set.node,
                    fragments,
                ));
            }
            Selection::FragmentSpread(spread) => {
                if let Some(definition) = fragments.get(&spread.node.fragment_name.node) {
                    out.extend(selected_fields(
                        &definition.node.selection_set.node,
                        fragments,
                    ));
                }
            }
        }
    }
    out
}

/// Reorder one value and everything under it.
fn order_value(value: &mut Value, set: &SelectionSet, fragments: &Fragments) {
    match value {
        Value::Object(map) => {
            let mut ordered: Vec<(Name, Value)> = Vec::new();
            for (key, sub_set) in selected_fields(set, fragments) {
                if let Some(field) = map.get(&key) {
                    let mut field = field.clone();
                    order_value(&mut field, &sub_set, fragments);
                    ordered.push((key, field));
                }
            }
            // A key the selection set does not name — the introspection
            // fields, a field a directive skipped — keeps its place at the
            // end, so nothing the answer carries is lost.
            for (key, field) in map.iter() {
                if !ordered.iter().any(|(name, _)| name == key) {
                    ordered.push((key.clone(), field.clone()));
                }
            }
            map.clear();
            for (key, field) in ordered {
                map.insert(key, field);
            }
        }
        Value::List(items) => {
            for item in items.iter_mut() {
                order_value(item, set, fragments);
            }
        }
        _ => {}
    }
}
