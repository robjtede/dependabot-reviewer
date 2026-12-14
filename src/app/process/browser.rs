use std::collections::{hash_map::Entry, HashMap, HashSet};

use dialoguer::{theme::ColorfulTheme, Confirm};
use error_stack::{Report, ResultExt as _};

use super::{ReviewItem, ReviewState};
use crate::{
    error::AppError,
    github::{version, DepUpdate},
};

pub(super) fn ready_to_approve(
    items: &[ReviewItem],
    state: &ReviewState,
    opened: &HashMap<String, String>,
) -> Result<bool, Report<AppError>> {
    let mut targets = unreviewed(items, state);
    targets.retain(|item| opened.get(&item.pr.api_url) != Some(&item.pr.head_sha));

    if !targets.is_empty()
        && Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt(format!(
                "Open {} unreviewed PR(s) before approval?",
                targets.len()
            ))
            .default(true)
            .interact()
            .change_context(AppError::Interactive)?
    {
        for item in targets {
            item.open()?;
        }
        return Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt("Finished reviewing? Continue with approval and merge?")
            .default(false)
            .interact()
            .change_context(AppError::Interactive);
    }

    Ok(true)
}

pub(super) fn unreviewed<'a>(items: &'a [ReviewItem], state: &ReviewState) -> Vec<&'a ReviewItem> {
    let skipped = duplicates(items.iter().map(|item| item.pr.dep_update.as_ref()));
    items
        .iter()
        .enumerate()
        .filter(|(index, item)| {
            !skipped.contains(index)
                && !item
                    .pr
                    .dep_update
                    .as_ref()
                    .is_some_and(|update| state.is_previously_reviewed(update))
        })
        .map(|(_, item)| item)
        .collect()
}

/// For a common target, the lowest starting version spans the largest update.
fn duplicates<'a>(updates: impl Iterator<Item = Option<&'a DepUpdate>>) -> HashSet<usize> {
    let mut representatives = HashMap::new();
    let mut skipped = HashSet::new();

    for (index, update) in updates.enumerate() {
        let Some(update) = update else { continue };
        let key = (&update.dep_type, &update.dep_name, &update.to_version);
        let start = version(&update.from_version);

        match representatives.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert((index, start));
            }
            Entry::Occupied(mut entry) => {
                let (previous, lowest) = entry.get();
                if start.as_ref().is_some_and(|v| {
                    lowest
                        .as_ref()
                        .is_none_or(|old| v.cmp_precedence(old).is_lt())
                }) {
                    skipped.insert(*previous);
                    entry.insert((index, start));
                } else {
                    skipped.insert(index);
                }
            }
        }
    }

    skipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::parse_dep_update;

    #[test]
    fn opens_the_widest_update_for_each_dependency() {
        let updates = [
            "Bump foo from 0.1.1 to 0.1.2",
            "Bump bar from 0.2.0 to 0.2.1",
            "Bump foo from 0.1.0 to 0.1.2",
        ]
        .map(|title| parse_dep_update(title, "dependabot/cargo/pkg"));

        assert_eq!(
            duplicates(updates.iter().map(Option::as_ref)),
            HashSet::from([0])
        );
    }
}
