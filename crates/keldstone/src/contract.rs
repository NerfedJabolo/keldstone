//! Richer runtime contract metadata for manifest v2 and OpenAPI.

use keldstone_core::{Input, InputConstraint, InputField, InputFieldConstraints, InputPart};

#[derive(Debug, Clone)]
pub(crate) struct InputFieldV2 {
    pub field: InputField,
    pub constraints: Vec<InputConstraint>,
}

#[derive(Debug, Clone)]
pub(crate) struct InputContractV2 {
    pub path: Vec<InputFieldV2>,
    pub query: Vec<InputFieldV2>,
    pub headers: Vec<InputFieldV2>,
    pub cookies: Vec<InputFieldV2>,
}

pub(crate) fn input_contract_v2<C: Input>() -> Option<InputContractV2> {
    let input = C::contract()?;
    let metadata = C::constraint_metadata();
    Some(InputContractV2 {
        path: attach_constraints(input.path, InputPart::Path, &metadata),
        query: attach_constraints(input.query, InputPart::Query, &metadata),
        headers: attach_constraints(C::header_contract(), InputPart::Header, &metadata),
        cookies: attach_constraints(C::cookie_contract(), InputPart::Cookie, &metadata),
    })
}

fn attach_constraints(
    fields: Vec<InputField>,
    part: InputPart,
    metadata: &[InputFieldConstraints],
) -> Vec<InputFieldV2> {
    fields
        .into_iter()
        .map(|field| {
            let constraints = metadata
                .iter()
                .find(|constraint| constraint.part == part && constraint.name == field.name)
                .map(|constraint| constraint.constraints.clone())
                .unwrap_or_default();
            InputFieldV2 { field, constraints }
        })
        .collect()
}
