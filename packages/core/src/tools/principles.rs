//! Built-in engineering principles adapted from pstack.
//!
//! The Markdown bodies live beside this file. pstack is MIT licensed; see
//! `principles/LICENSE` and `principles/NOTICE.md`.
//!
//! [`PRINCIPLES`] is the single source for both the always-available prompt
//! index and exact-name lookup through the `skill` tool.

use std::fmt::Write as _;

/// Built-in names are reserved so a workspace skill cannot impersonate one.
pub(crate) const PREFIX: &str = "oaklet-principle-";

enum Trigger {
    Required(&'static str),
    Optional(&'static str),
}

pub(crate) struct Principle {
    pub slug: &'static str,
    trigger: Trigger,
    pub body: &'static str,
}

pub(crate) const PRINCIPLES: &[Principle] = &[
    Principle {
        slug: "laziness-protocol",
        trigger: Trigger::Optional(
            "Scoping a refactor, adding a wrapper, or duplicating a decision.",
        ),
        body: include_str!("principles/laziness-protocol.md"),
    },
    Principle {
        slug: "foundational-thinking",
        trigger: Trigger::Optional(
            "Building a subsystem with undecided data shapes, access patterns, or scaffolding.",
        ),
        body: include_str!("principles/foundational-thinking.md"),
    },
    Principle {
        slug: "redesign-from-first-principles",
        trigger: Trigger::Optional(
            "A requirement breaks an assumption shared across callers or layers.",
        ),
        body: include_str!("principles/redesign-from-first-principles.md"),
    },
    Principle {
        slug: "attack-the-premise",
        trigger: Trigger::Required(
            "Two fixes sharing an assumption fail the same check. \
            State and test the assumption before another fix.",
        ),
        body: include_str!("principles/attack-the-premise.md"),
    },
    Principle {
        slug: "subtract-before-you-add",
        trigger: Trigger::Optional("Changing code with removable paths, options, or dependencies."),
        body: include_str!("principles/subtract-before-you-add.md"),
    },
    Principle {
        slug: "minimize-reader-load",
        trigger: Trigger::Optional(
            "Refactoring forwarding layers or mutable state that obscure values or ownership.",
        ),
        body: include_str!("principles/minimize-reader-load.md"),
    },
    Principle {
        slug: "outcome-oriented-execution",
        trigger: Trigger::Optional(
            "Verifying an isolated migration or rewrite that allows temporary breakage.",
        ),
        body: include_str!("principles/outcome-oriented-execution.md"),
    },
    Principle {
        slug: "experience-first",
        trigger: Trigger::Optional(
            "Choosing between easier implementation and a materially better user workflow.",
        ),
        body: include_str!("principles/experience-first.md"),
    },
    Principle {
        slug: "exhaust-the-design-space",
        trigger: Trigger::Optional(
            "Designing an interaction or architecture without an established pattern.",
        ),
        body: include_str!("principles/exhaust-the-design-space.md"),
    },
    Principle {
        slug: "build-the-lever",
        trigger: Trigger::Optional("Replacing substantial manual batch work with a reusable tool."),
        body: include_str!("principles/build-the-lever.md"),
    },
    Principle {
        slug: "model-the-domain",
        trigger: Trigger::Optional(
            "Redesigning parallel lifecycle flags or repeated domain logic.",
        ),
        body: include_str!("principles/model-the-domain.md"),
    },
    Principle {
        slug: "boundary-discipline",
        trigger: Trigger::Optional(
            "Keeping external data, validation, or framework objects out of business logic.",
        ),
        body: include_str!("principles/boundary-discipline.md"),
    },
    Principle {
        slug: "type-system-discipline",
        trigger: Trigger::Optional(
            "Typing APIs with interchangeable primitives, unhandled variants, or duplicate schemas.",
        ),
        body: include_str!("principles/type-system-discipline.md"),
    },
    Principle {
        slug: "make-operations-idempotent",
        trigger: Trigger::Optional(
            "Designing writes or recovery that may retry after partial completion.",
        ),
        body: include_str!("principles/make-operations-idempotent.md"),
    },
    Principle {
        slug: "migrate-callers-then-delete-legacy-apis",
        trigger: Trigger::Optional("Replacing an internal API when all callers can migrate."),
        body: include_str!("principles/migrate-callers-then-delete-legacy-apis.md"),
    },
    Principle {
        slug: "separate-before-serializing-shared-state",
        trigger: Trigger::Optional("Locking or serializing independent writes to shared state."),
        body: include_str!("principles/separate-before-serializing-shared-state.md"),
    },
    Principle {
        slug: "prove-it-works",
        trigger: Trigger::Optional("Verifying behavior when only indirect evidence exists."),
        body: include_str!("principles/prove-it-works.md"),
    },
    Principle {
        slug: "fix-root-causes",
        trigger: Trigger::Optional("Patching a symptom with a possible upstream cause."),
        body: include_str!("principles/fix-root-causes.md"),
    },
    Principle {
        slug: "sequence-verifiable-units",
        trigger: Trigger::Optional(
            "Splitting or ordering concrete edits, migrations, commits, or PRs for independent verification.",
        ),
        body: include_str!("principles/sequence-verifiable-units.md"),
    },
    Principle {
        slug: "test-behavior-not-implementation",
        trigger: Trigger::Optional(
            "Choosing between assertions about internals and observable behavior.",
        ),
        body: include_str!("principles/test-behavior-not-implementation.md"),
    },
    Principle {
        slug: "explain-the-number",
        trigger: Trigger::Required(
            "Only before collecting or interpreting benchmark or eval results \
            that decide whether to make or merge a change. Goals, estimates and conceptual questions alone do not qualify. \
            Tell the user the baseline and numeric decision threshold before measuring.",
        ),
        body: include_str!("principles/explain-the-number.md"),
    },
    Principle {
        slug: "encode-lessons-in-structure",
        trigger: Trigger::Optional("Enforcing repeated corrections with an invariant or check."),
        body: include_str!("principles/encode-lessons-in-structure.md"),
    },
];

/// The principle with this exact reserved name, if any.
pub(crate) fn get(name: &str) -> Option<&'static Principle> {
    let slug = name.strip_prefix(PREFIX)?;
    PRINCIPLES.iter().find(|principle| principle.slug == slug)
}

/// Compact always-on index for the `skill` tool's system-prompt guidance.
pub(crate) fn index_guidance() -> String {
    let mut required = String::new();
    let mut optional = String::new();
    for principle in PRINCIPLES {
        let (section, condition) = match principle.trigger {
            Trigger::Required(condition) => (&mut required, condition),
            Trigger::Optional(condition) => (&mut optional, condition),
        };
        let _ = writeln!(section, "- {}: {condition}", principle.slug);
    }
    format!(
        "Built-in engineering principles (read-only guidance). Follow workspace rules and approvals.\n\
         For `skill`, prepend `{PREFIX}` to the selected slug below. Reuse principles already in context.\n\
         Required when the stated condition holds. Unless already loaded, call `skill` alone and wait before acting.\n\
         {required}\
         Optional. Answer routine questions, explanations and general reviews directly. \
         Load only if guidance would materially change your next action or decision. Topic overlap alone is insufficient. \
         Reassess only when new evidence changes the task.\n\
         {optional}",
        optional = optional.trim_end()
    )
}

pub(crate) fn render(principle: &Principle) -> String {
    format!(
        "<skill_content name=\"{}{}\">\n\
<skill_instructions>\n{}\n</skill_instructions>\n\
</skill_content>",
        PREFIX,
        principle.slug,
        principle.body.trim(),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{PREFIX, PRINCIPLES, get, index_guidance};

    /// The pstack titles this build ships. Keeping the list in the test means a
    /// dropped or renamed principle fails instead of silently shrinking.
    const EXPECTED: [&str; 22] = [
        "Laziness Protocol",
        "Foundational Thinking",
        "Redesign from First Principles",
        "Attack the Premise",
        "Subtract Before You Add",
        "Minimize Reader Load",
        "Outcome-Oriented Execution",
        "Experience First",
        "Exhaust the Design Space",
        "Build the Lever",
        "Model the Domain",
        "Boundary Discipline",
        "Type System Discipline",
        "Make Operations Idempotent",
        "Migrate Callers Then Delete Legacy APIs",
        "Separate Before Serializing Shared State",
        "Prove It Works",
        "Fix Root Causes",
        "Sequence Work into Verifiable Units",
        "Test Behavior, Not Implementation",
        "Explain the Number",
        "Encode Lessons in Structure",
    ];

    #[test]
    fn catalog_has_every_principle_once_with_a_markdown_title() {
        assert_eq!(PRINCIPLES.len(), EXPECTED.len());

        let titles: HashSet<_> = PRINCIPLES
            .iter()
            .filter_map(|principle| principle.body.lines().next()?.strip_prefix("# "))
            .collect();
        assert_eq!(titles.len(), EXPECTED.len());
        for expected in EXPECTED {
            assert!(titles.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn compact_index_lists_each_slug_once_with_a_loadable_name() {
        let guidance = index_guidance();
        assert_eq!(guidance.matches(PREFIX).count(), 1);
        let entries: Vec<_> = guidance
            .lines()
            .filter_map(|line| line.strip_prefix("- "))
            .collect();
        assert_eq!(entries.len(), PRINCIPLES.len());
        let mut slugs = HashSet::new();
        for entry in entries {
            let (slug, condition) = entry.split_once(": ").unwrap();
            assert!(slugs.insert(slug), "duplicate {slug}");
            assert!(get(&format!("{PREFIX}{slug}")).is_some(), "{slug}");
            assert!(!condition.is_empty() && condition.ends_with('.'), "{slug}");
        }
    }

    #[test]
    fn only_repeated_failures_and_decisive_measurements_require_loading() {
        let guidance = index_guidance();
        let (_, sections) = guidance
            .split_once("Required when the stated condition holds.")
            .unwrap();
        let (required, optional) = sections.split_once("Optional.").unwrap();
        let required_slugs: HashSet<_> = required
            .lines()
            .filter_map(|line| Some(line.strip_prefix("- ")?.split_once(": ")?.0))
            .collect();
        assert_eq!(
            required_slugs,
            HashSet::from(["attack-the-premise", "explain-the-number"])
        );
        assert!(required.contains("Two fixes sharing an assumption fail the same check"));
        assert!(
            required.contains(
                "benchmark or eval results that decide whether to make or merge a change"
            )
        );
        assert!(
            required.contains("Goals, estimates and conceptual questions alone do not qualify")
        );
        assert!(
            optional
                .contains("Answer routine questions, explanations and general reviews directly")
        );
        assert!(optional.contains("materially change your next action or decision"));
        assert!(optional.contains("Reassess only when new evidence changes the task"));
        assert!(optional.contains("- sequence-verifiable-units:"));
    }

    #[test]
    fn lookup_requires_the_exact_reserved_name() {
        assert!(get("oaklet-principle-fix-root-causes").is_some());
        assert!(get("fix-root-causes").is_none());
        assert!(get("oaklet-principle-fix-root-cause").is_none());
        assert!(get("oaklet-principle-").is_none());
    }
}
