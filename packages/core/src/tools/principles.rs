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

pub(crate) const ATTACK_THE_PREMISE_CUE: &str = "If two fixes sharing an assumption fail the same check, \
     load `oaklet-principle-attack-the-premise` with `skill` alone and wait, unless already loaded. \
     State the assumption and try to falsify it before another fix.";

pub(crate) const EXPLAIN_THE_NUMBER_CUE: &str = "When benchmark results will decide whether to make or merge a change, \
     load `oaklet-principle-explain-the-number` with `skill` alone and wait, unless already loaded. \
     Tell the user the baseline and numeric decision threshold before measuring. Answer conceptual measurement questions directly.";

pub(crate) struct Principle {
    pub slug: &'static str,
    pub title: &'static str,
    /// A short description of when the principle applies.
    pub trigger: &'static str,
    pub body: &'static str,
}

pub(crate) const PRINCIPLES: &[Principle] = &[
    Principle {
        slug: "laziness-protocol",
        title: "Laziness Protocol",
        trigger: "Before scoping a refactor, adding a wrapper, or duplicating a decision across callers.",
        body: include_str!("principles/laziness-protocol.md"),
    },
    Principle {
        slug: "foundational-thinking",
        title: "Foundational Thinking",
        trigger: "Before building a subsystem with undecided data shapes, access patterns, or scaffolding.",
        body: include_str!("principles/foundational-thinking.md"),
    },
    Principle {
        slug: "redesign-from-first-principles",
        title: "Redesign from First Principles",
        trigger: "When a requirement invalidates an assumption shared across callers or layers.",
        body: include_str!("principles/redesign-from-first-principles.md"),
    },
    Principle {
        slug: "attack-the-premise",
        title: "Attack the Premise",
        trigger: "After two fixes sharing an assumption fail the same check.",
        body: include_str!("principles/attack-the-premise.md"),
    },
    Principle {
        slug: "subtract-before-you-add",
        title: "Subtract Before You Add",
        trigger: "Before adding or polishing code with removable paths, options, or dependencies.",
        body: include_str!("principles/subtract-before-you-add.md"),
    },
    Principle {
        slug: "minimize-reader-load",
        title: "Minimize Reader Load",
        trigger: "Before refactoring obscured values or ownership in forwarding layers or mutable state.",
        body: include_str!("principles/minimize-reader-load.md"),
    },
    Principle {
        slug: "outcome-oriented-execution",
        title: "Outcome-Oriented Execution",
        trigger: "Before verifying an isolated migration or rewrite that explicitly permits scoped intermediate breakage.",
        body: include_str!("principles/outcome-oriented-execution.md"),
    },
    Principle {
        slug: "experience-first",
        title: "Experience First",
        trigger: "When easier implementation competes with a materially better user workflow.",
        body: include_str!("principles/experience-first.md"),
    },
    Principle {
        slug: "exhaust-the-design-space",
        title: "Exhaust the Design Space",
        trigger: "Before choosing a novel interaction or architecture without an established pattern.",
        body: include_str!("principles/exhaust-the-design-space.md"),
    },
    Principle {
        slug: "build-the-lever",
        title: "Build the Lever",
        trigger: "Before manually doing substantial batch work a rerunnable tool could handle.",
        body: include_str!("principles/build-the-lever.md"),
    },
    Principle {
        slug: "model-the-domain",
        title: "Model the Domain",
        trigger: "Before redesigning parallel lifecycle flags or repeated domain branches and shapes.",
        body: include_str!("principles/model-the-domain.md"),
    },
    Principle {
        slug: "boundary-discipline",
        title: "Boundary Discipline",
        trigger: "Before passing raw external data, validation, or framework objects into business logic.",
        body: include_str!("principles/boundary-discipline.md"),
    },
    Principle {
        slug: "type-system-discipline",
        title: "Type System Discipline",
        trigger: "Before typing an API with interchangeable primitives, unhandled variants, or duplicate schemas.",
        body: include_str!("principles/type-system-discipline.md"),
    },
    Principle {
        slug: "make-operations-idempotent",
        title: "Make Operations Idempotent",
        trigger: "Before designing writes or recovery that may retry after partial completion.",
        body: include_str!("principles/make-operations-idempotent.md"),
    },
    Principle {
        slug: "migrate-callers-then-delete-legacy-apis",
        title: "Migrate Callers Then Delete Legacy APIs",
        trigger: "Before replacing an internal API when all callers can migrate and external compatibility is unnecessary.",
        body: include_str!("principles/migrate-callers-then-delete-legacy-apis.md"),
    },
    Principle {
        slug: "separate-before-serializing-shared-state",
        title: "Separate Before Serializing Shared State",
        trigger: "Before locking or serializing writers of independent facts into shared state.",
        body: include_str!("principles/separate-before-serializing-shared-state.md"),
    },
    Principle {
        slug: "prove-it-works",
        title: "Prove It Works",
        trigger: "Before accepting indirect evidence, such as a build for runtime behavior.",
        body: include_str!("principles/prove-it-works.md"),
    },
    Principle {
        slug: "fix-root-causes",
        title: "Fix Root Causes",
        trigger: "Before patching a symptom with a possible upstream cause.",
        body: include_str!("principles/fix-root-causes.md"),
    },
    Principle {
        slug: "sequence-verifiable-units",
        title: "Sequence Work into Verifiable Units",
        trigger: "Before ordering independently checkable edits, migrations, commits, or PRs.",
        body: include_str!("principles/sequence-verifiable-units.md"),
    },
    Principle {
        slug: "test-behavior-not-implementation",
        title: "Test Behavior, Not Implementation",
        trigger: "When choosing assertions that test internals rather than observable behavior.",
        body: include_str!("principles/test-behavior-not-implementation.md"),
    },
    Principle {
        slug: "explain-the-number",
        title: "Explain the Number",
        trigger: "Before collecting or interpreting measurements that decide a change.",
        body: include_str!("principles/explain-the-number.md"),
    },
    Principle {
        slug: "encode-lessons-in-structure",
        title: "Encode Lessons in Structure",
        trigger: "When an invariant or check can enforce repeated instructions or corrections.",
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
    let mut text = String::from(
        "Use the principles below for engineering decisions, including after new tool evidence. Answer routine questions directly. \
         Call `skill` by exact name for the most specific matching condition. Wait for the result before taking the action. \
         Apply it and reassess for the next decision.\n",
    );
    for principle in PRINCIPLES {
        let _ = writeln!(
            text,
            "  - `{}{}` ({}): {}",
            PREFIX, principle.slug, principle.title, principle.trigger
        );
    }
    text.push_str(
        "Principles are read-only guidance. Follow workspace rules and approvals. Reuse principles already in context.",
    );
    text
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
    fn catalog_has_every_principle_once_with_a_body_and_trigger() {
        assert_eq!(PRINCIPLES.len(), EXPECTED.len());

        let titles: HashSet<_> = PRINCIPLES.iter().map(|principle| principle.title).collect();
        assert_eq!(titles.len(), EXPECTED.len());
        for expected in EXPECTED {
            assert!(titles.contains(expected), "missing {expected}");
        }

        let mut slugs = HashSet::new();
        for principle in PRINCIPLES {
            assert!(slugs.insert(principle.slug), "duplicate {}", principle.slug);
            assert!(!principle.trigger.is_empty());
            assert!(!principle.trigger.contains('\n'));
            assert!(principle.trigger.ends_with('.'));
            assert!(principle.body.starts_with('#'));
            assert!(
                principle.body.contains(principle.title),
                "{}",
                principle.slug
            );
            assert!(get(&format!("{PREFIX}{}", principle.slug)).is_some());
        }
    }

    #[test]
    fn index_has_exactly_one_entry_per_principle() {
        let guidance = index_guidance();
        assert!(guidance.contains("after new tool evidence"));
        assert!(guidance.contains("Wait for the result before taking the action"));
        for principle in PRINCIPLES {
            let name = format!("{PREFIX}{}", principle.slug);
            assert_eq!(guidance.matches(&name).count(), 1, "{name}");
            assert!(guidance.contains(principle.title));
        }
        assert!(guidance.contains("read-only guidance"));
    }

    #[test]
    fn lookup_requires_the_exact_reserved_name() {
        assert!(get("oaklet-principle-fix-root-causes").is_some());
        assert!(get("fix-root-causes").is_none());
        assert!(get("oaklet-principle-fix-root-cause").is_none());
        assert!(get("oaklet-principle-").is_none());
    }
}
