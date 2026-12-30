//! How the columns that a query returns are shown.
//!
//! A decimal does not keep the zeros it was written with: 2.50 is 2.5. A
//! column that is declared `DECIMAL(10, 2)` shows them all the same, and so do
//! sums of it, which the types of a query tell before it runs.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::ast::StatementBlock;
use leaph_gql::type_check::infer_statement_block_output_types_with_parameters;
use leaph_gql::type_check::types::{infer_literal, shown_scale};

use crate::catalog::Catalog;
use crate::parsed::tables::Named;
use crate::plan::Plan;
use crate::plan::column::ResultColumn;

/// The columns that a query returns by their names, and how many digits after
/// the point the decimals of each are shown with at least.
pub(in crate::parsed) struct Scales(Vec<(String, u32)>);

impl Scales {
    /// Those of `block`, over the tables that `catalog` declares and for the
    /// values of `parameters`.
    pub(in crate::parsed) fn of(
        block: &StatementBlock,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Self {
        let parameters = parameters.iter();
        let parameters = parameters.map(|(name, value)| (name.clone(), infer_literal(value)));
        let types = infer_statement_block_output_types_with_parameters(
            block,
            &Named::new(catalog),
            &parameters.collect(),
        );
        let scales = types.into_iter();
        let scales = scales.map(|(name, kind)| (name, shown_scale(&kind).unwrap_or(0)));
        Self(scales.collect())
    }

    /// The columns of `plan`. They stand in the same places, but for those of
    /// a `RETURN *`, whose names are all different.
    pub(in crate::parsed) fn columns(&self, plan: &Plan) -> Vec<ResultColumn> {
        let columns = plan.columns.iter().enumerate();
        let columns = columns.map(|(at, (name, _))| {
            let is_it = |known: &&(String, u32)| known.0 == *name;
            let here = self.0.get(at).filter(is_it);
            let known = here.or_else(|| self.0.iter().find(is_it));
            ResultColumn::new(name.clone()).scaled(known.map_or(0, |(_, scale)| *scale))
        });
        columns.collect()
    }
}
