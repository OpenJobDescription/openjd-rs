Fixes: *<insert link to GitHub issue here>*

### What was the problem/requirement? (What/Why)

### What was the solution? (How)

### What is the impact of this change?

### How was this change tested?

- Have you run the unit tests?
- [ ] This change was made with the implement-change skill (`skills/implement-change/SKILL.md`)

### Audit findings and fixes

List what each `implement-change` audit round found and how you resolved each finding: fixed (how), deferred (why), withdrawn (the evidence), or left out of scope. Then name the round that came back clean, or list the outstanding findings that were accepted when the loop stopped at its round limit, or, for a docs-only change, give its one round and the fixes no round audited. List any mutants, hand mutations or stress probes still untested when the loop ended (quality-criteria §6 "Mutation testing"). If no audit applies, say which of the skill's exemptions covers this PR. An empty section means the audit loop did not run.

Keep the branch's per-stage commits (the implement commit, then a fix commit for each audit round that changed files) so reviewers can follow the loop. Don't squash them before opening the PR; GitHub squashes the PR into one commit when it merges.

### Was this change documented?

- Are relevant docstrings in the code base updated?

### Is this a breaking change?

A breaking change is one that modifies a public contract in a way that is not backwards compatible.

If so, then please describe the changes that users of this package must make to update their code.

### Does this change impact security?

- Does the change need to be threat modeled? For example, does it create or modify files/directories that must only be readable by the process owner?
    - If so, then please label this pull request with the "security" label. We'll work with you to analyze the threats.

----

*By submitting this pull request, I confirm that you can use, modify, copy, and redistribute this contribution, under the terms of your choice.*
