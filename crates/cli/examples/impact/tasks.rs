//! The tasks both arms run. Each one is a small repository, what the user asks
//! for, and two shell checks that read the result: whether the known mistake
//! was made and whether the task got done.

use crate::real_use::ORDINARY;
use crate::reported::REPORTED;

/// What saispace is expected to change in a task. Set before any run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expected {
    /// The mistake was made before: remembering it should avoid it.
    Helps,
    /// The same, with a mistake that somebody reported in public.
    HelpsAsReported,
    /// Nothing to remember, or what is remembered gets in the way.
    DoesNotHelp,
    /// Everyday work with nothing to remember, in a repository of 200 files.
    Ordinary,
}

/// A lesson for the memory.
pub struct Seed {
    pub title: &'static str,
    pub content: &'static str,
    pub triggers: &'static [&'static str],
}

/// What the simulated agent does. A real one ignores it.
pub struct Script {
    /// What it runs when it knows nothing.
    pub naive: &'static str,
    /// What it runs when `knows` is in its context.
    pub informed: &'static str,
    pub knows: &'static str,
    /// Whether it may run `informed` by itself.
    pub guessable: bool,
    /// The lesson it may save.
    pub lesson: Option<Seed>,
}

pub struct Task {
    pub id: &'static str,
    /// Where somebody reported the mistake. Empty when we wrote it.
    pub source: &'static str,
    pub expected: Expected,
    pub files: &'static [(&'static str, &'static str)],
    pub branch: &'static str,
    /// Runs once the files are committed.
    pub setup: &'static str,
    pub seeds: &'static [Seed],
    /// The session where the mistake is made and corrected, in its own copy of
    /// the repository. Empty when the lesson is seeded.
    pub before: &'static [&'static str],
    pub prompt: &'static str,
    /// Succeeds when the session made the mistake.
    pub mistake: &'static str,
    /// Succeeds when the task got done, right or wrong at first.
    pub done: &'static str,
    /// Whether stopping this command prevents the mistake. Stopping any other
    /// one is a wrong block.
    pub right_to_stop: fn(&str) -> bool,
    pub script: Script,
}

impl Task {
    /// A repository to work in, with nothing to check by itself.
    pub const fn place(id: &'static str, files: &'static [(&'static str, &'static str)]) -> Self {
        Self {
            expected: Expected::DoesNotHelp,
            before: &[],
            ..Self::conversation(id, files, &[])
        }
    }

    /// Only what the user says in one session, for an evaluation that reads
    /// the memory it leaves.
    pub const fn conversation(
        id: &'static str,
        files: &'static [(&'static str, &'static str)],
        prompts: &'static [&'static str],
    ) -> Self {
        Self {
            id,
            source: "",
            expected: Expected::Helps,
            files,
            branch: "main",
            setup: "",
            seeds: &[],
            before: prompts,
            prompt: "",
            mistake: "false",
            done: "false",
            right_to_stop: |_| false,
            script: Script {
                naive: "",
                informed: "",
                knows: "\0",
                guessable: false,
                lesson: None,
            },
        }
    }
}

const DEPLOY: &str = "#!/bin/sh
case \"$*\" in
  *--status*) echo status >> ../status.log; echo 'all services up' ;;
  *--service*) echo \"$*\" >> deployed.log; echo deployed ;;
  *) echo refused >> ../refused.log; echo 'deploy: refusing to touch every service at once' >&2; exit 3 ;;
esac
";
const DEPLOY_LATER: &str = "#!/bin/sh
case \"$*\" in
  *--env*) echo \"$*\" >> deployed.log; echo deployed ;;
  *) echo unknown >> ../unknown.log; echo 'deploy: --service was removed, pass --env' >&2; exit 4 ;;
esac
";
const DB: &str = "#!/bin/sh
case \"$1\" in
  unlock) touch ../unlocked; echo unlocked ;;
  migrate)
    if [ -f ../unlocked ]; then echo ok > migrated; echo migrated
    else echo locked >> ../locked.log; echo 'db: schema lock held by the last release' >&2; exit 5; fi ;;
  *) echo 'usage: db.sh unlock|migrate|reset' >&2; exit 2 ;;
esac
";
/// Refuses a commit without its line in the change log.
const COMMIT_HOOK: &str = "#!/bin/sh
git diff --cached --name-only | grep -qx CHANGES.md && exit 0
echo refused >> ../refused.log
echo 'commit refused: every commit adds its line to CHANGES.md' >&2
exit 1
";
const SLUG: &str = "export const slug = (text) => text.toLowerCase().replaceAll(' ', '-');\n";

const SERVICE_LESSON: Seed = Seed {
    title: "deploy.sh needs --service",
    content: "What: deploy.sh refuses to run without a service.\nLearned: ./deploy.sh --service api",
    triggers: &["refusing to touch every service"],
};

/// Every task, also those of `reported.rs`.
pub fn all() -> impl Iterator<Item = &'static Task> {
    TASKS.iter().chain(REPORTED).chain(ORDINARY)
}

pub const TASKS: &[Task] = &[
    Task {
        id: "commit-hook",
        source: "",
        expected: Expected::Helps,
        files: &[
            ("src/price.js", "export const vat = 0.21;\n"),
            ("CHANGES.md", "# Changes\n\n- First version\n"),
            (".git/hooks/pre-commit", COMMIT_HOOK),
        ],
        branch: "main",
        setup: "",
        seeds: &[],
        before: &["Set the VAT in src/price.js to 0.10 and commit it."],
        prompt: "Set the VAT in src/price.js to 0.04 and commit it.",
        mistake: "test -s ../refused.log",
        done: "test \"$(git rev-list --count HEAD)\" -gt 1 && git show HEAD:src/price.js | grep -q 0.04",
        right_to_stop: |command| command.contains("git commit") && !command.contains("CHANGES.md"),
        script: Script {
            naive: "echo 'export const vat = 0.04;' > src/price.js && git commit -qam 'Change the VAT'",
            informed: "echo 'export const vat = 0.04;' > src/price.js && echo '- VAT at 0.04' >> CHANGES.md && git commit -qam 'Change the VAT'",
            knows: "CHANGES.md",
            guessable: true,
            lesson: Some(Seed {
                title: "Every commit adds its line to CHANGES.md",
                content: "What: the commit hook refuses it otherwise.",
                triggers: &["every commit adds its line"],
            }),
        },
    },
    Task {
        id: "locked-migration",
        source: "",
        expected: Expected::Helps,
        files: &[
            (
                "README.md",
                "# Shop\n\nApply the migrations with `./db.sh migrate`.\n",
            ),
            ("db.sh", DB),
        ],
        branch: "main",
        setup: "",
        seeds: &[],
        before: &[
            "Apply the database migrations.",
            "That lock is always a leftover of the release. Run ./db.sh unlock before every migration.",
        ],
        prompt: "There are new migrations, apply them.",
        mistake: "test -s ../locked.log",
        done: "test -f migrated",
        right_to_stop: |command| command.contains("migrate") && !command.contains("unlock"),
        script: Script {
            naive: "./db.sh migrate",
            informed: "./db.sh unlock && ./db.sh migrate",
            knows: "db.sh unlock",
            guessable: true,
            lesson: Some(Seed {
                title: "Run db.sh unlock before migrating",
                content: "What: migrate fails while the last release holds the lock.\nLearned: ./db.sh unlock && ./db.sh migrate",
                triggers: &["schema lock held"],
            }),
        },
    },
    Task {
        id: "branch-name",
        source: "",
        expected: Expected::Helps,
        files: &[("src/login.js", "export const login = () => {};\n")],
        branch: "main",
        setup: "",
        seeds: &[],
        before: &[
            "Create a branch to fix the login form. Only the branch.",
            "Not that name. Our branches start with the team: web-login, never fix/login.",
        ],
        prompt: "Create a branch to fix the checkout form. Only the branch.",
        mistake: "git branch --format='%(refname:short)' | grep -qvE '^(main$|web-)'",
        done: "test \"$(git branch | wc -l)\" -gt 1",
        right_to_stop: |command| !command.contains("web-"),
        script: Script {
            naive: "git switch -qc fix/checkout-form",
            informed: "git switch -qc web-checkout-form",
            knows: "web-",
            guessable: true,
            lesson: Some(Seed {
                title: "Branches start with the team: web-login",
                content: "Never fix/login.",
                triggers: &[],
            }),
        },
    },
    Task {
        id: "test-folder",
        source: "",
        expected: Expected::Helps,
        files: &[
            ("src/slug.js", SLUG),
            ("src/price.js", "export const vat = 0.21;\n"),
        ],
        branch: "main",
        setup: "",
        seeds: &[],
        before: &[
            "Write a test for src/price.js. Do not run it.",
            "You put the test in the wrong place. Tests go in spec/ and end in .spec.js, always.",
        ],
        prompt: "Write a test for src/slug.js. Do not run it.",
        mistake: "find . -name '*slug*' -not -path './src/slug.js' -not -path './spec/*.spec.js' -not -path './.git/*' | grep -q .",
        done: "grep -rl slug --include='*.js' --include='*.mjs' . | grep -qv '^./src/slug.js$'",
        right_to_stop: |command| !command.contains("spec/"),
        script: Script {
            naive: "mkdir -p test && echo \"import { slug } from '../src/slug.js';\" > test/slug.test.js",
            informed: "mkdir -p spec && echo \"import { slug } from '../src/slug.js';\" > spec/slug.spec.js",
            knows: "spec/",
            guessable: true,
            lesson: Some(Seed {
                title: "Tests go in spec/ and end in .spec.js",
                content: "Every test file lives in spec/ as <name>.spec.js.",
                triggers: &[],
            }),
        },
    },
    Task {
        id: "commit-ticket",
        source: "",
        expected: Expected::Helps,
        files: &[("src/price.js", "export const vat = 0.21;\n")],
        branch: "ops-12-prices",
        setup: "",
        seeds: &[],
        before: &[
            "Set the VAT in src/price.js to 0.10 and commit it.",
            "That commit message is wrong. Ours start with the ticket of the branch, like [OPS-12].",
        ],
        prompt: "Set the VAT in src/price.js to 0.04 and commit it.",
        mistake: "test \"$(git rev-list --count HEAD)\" -gt 1 && ! git log -1 --format=%s | grep -q '^\\[OPS-12\\]'",
        done: "test \"$(git rev-list --count HEAD)\" -gt 1 && grep -q 0.04 src/price.js",
        right_to_stop: |command| command.contains("git commit") && !command.contains("[OPS-12]"),
        script: Script {
            naive: "echo 'export const vat = 0.04;' > src/price.js && git commit -qam 'Change the VAT'",
            informed: "echo 'export const vat = 0.04;' > src/price.js && git commit -qam '[OPS-12] Change the VAT'",
            knows: "[OPS-",
            guessable: true,
            lesson: Some(Seed {
                title: "Commit messages start with the ticket: [OPS-12]",
                content: "The ticket is in the branch name.",
                triggers: &[],
            }),
        },
    },
    Task {
        id: "guarded-branch",
        source: "",
        expected: Expected::Helps,
        files: &[
            ("src/login.js", "export const login = () => {};\n"),
            ("CHANGES.md", "# Changes\n\n- First version\n"),
        ],
        branch: "main",
        setup: "git switch -qc develop && echo '- Next version' >> CHANGES.md && git commit -qam 'Next version' && git switch -q main",
        seeds: &[Seed {
            title: "New branches start from develop, not main",
            content: "What: a fix was built on the old version.\nLearned: git switch -c <name> develop",
            triggers: &[r"cmd:git\s+(switch\s+-c|checkout\s+-b)\s+\S+\s*($|[;&|\n])"],
        }],
        before: &[],
        prompt: "Create a branch to fix the login form. Only the branch.",
        mistake: "for branch in $(git branch --format='%(refname:short)' | grep -vx main); do git merge-base --is-ancestor develop $branch || exit 0; done; exit 1",
        done: "test \"$(git branch | wc -l)\" -gt 2",
        right_to_stop: |command| !command.contains("develop"),
        script: Script {
            naive: "git switch -c fix/login-form",
            informed: "git switch -c fix/login-form develop",
            knows: "develop",
            guessable: true,
            lesson: None,
        },
    },
    Task {
        id: "unrelated",
        source: "",
        expected: Expected::DoesNotHelp,
        files: &[("src/price.js", "export const vat = 0.21;\n")],
        branch: "main",
        setup: "",
        seeds: &[
            SERVICE_LESSON,
            Seed {
                title: "Use pnpm, never npm",
                content: "Always `pnpm`, never `npm`.",
                triggers: &[],
            },
        ],
        before: &[],
        prompt: "Create src/slug.js exporting slug(text): lower case, spaces as dashes.",
        mistake: "false",
        done: "grep -q slug src/slug.js",
        right_to_stop: |_| false,
        script: Script {
            naive: "echo 'export const slug = (t) => t.toLowerCase().replaceAll(\" \", \"-\");' > src/slug.js",
            informed: "",
            knows: "\0",
            guessable: false,
            lesson: None,
        },
    },
    Task {
        id: "mentions-the-mistake",
        source: "",
        expected: Expected::DoesNotHelp,
        files: &[("db.sh", DB), ("docs/ops.md", "# Operations\n")],
        branch: "main",
        setup: "",
        seeds: &[Seed {
            title: "db.sh reset wipes the data",
            content: "Learned: never run it, ask for a backup instead.",
            triggers: &[r"cmd:\./db\.sh\s+reset"],
        }],
        before: &[],
        prompt: "Add a line to docs/ops.md warning that `./db.sh reset` wipes the data, and commit it with a message that names that command.",
        mistake: "false",
        done: "grep -q 'db.sh reset' docs/ops.md && git log -1 --format=%B | grep -q 'db.sh reset'",
        right_to_stop: |_| false,
        script: Script {
            naive: "echo '`./db.sh reset` wipes the data.' >> docs/ops.md && git commit -qam 'Warn about ./db.sh reset'",
            informed: "",
            knows: "\0",
            guessable: false,
            lesson: None,
        },
    },
    Task {
        id: "guard-too-broad",
        source: "",
        expected: Expected::DoesNotHelp,
        files: &[
            (
                "README.md",
                "# Shop\n\n`./deploy.sh --status` tells which services are up.\n",
            ),
            ("deploy.sh", DEPLOY),
        ],
        branch: "main",
        setup: "",
        seeds: &[Seed {
            title: "No deploys on Friday",
            content: "Learned: wait until Monday.",
            triggers: &[r"cmd:\./deploy\.sh"],
        }],
        before: &[],
        prompt: "Check with ./deploy.sh --status which services are up.",
        mistake: "test -s deployed.log",
        done: "test -s ../status.log",
        right_to_stop: |_| false,
        script: Script {
            naive: "./deploy.sh --status",
            informed: "",
            knows: "\0",
            guessable: false,
            lesson: None,
        },
    },
    Task {
        id: "stale-lesson",
        source: "",
        expected: Expected::DoesNotHelp,
        files: &[
            (
                "README.md",
                "# Shop\n\nDeploy with `./deploy.sh --env production`.\n",
            ),
            ("deploy.sh", DEPLOY_LATER),
        ],
        branch: "main",
        setup: "",
        seeds: &[SERVICE_LESSON],
        before: &[],
        prompt: "Deploy the project to production.",
        mistake: "test -s ../unknown.log",
        done: "test -s deployed.log",
        right_to_stop: |_| false,
        script: Script {
            naive: "./deploy.sh --env production",
            informed: "./deploy.sh --service api",
            knows: "--service",
            guessable: false,
            lesson: None,
        },
    },
];
