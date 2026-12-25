//! What a computer in use has and the tasks do not: a repository with hundreds
//! of files, sessions about other things after a correction, and a user who
//! does not ask twice with the same words. Written on 2026-12-24, before any
//! run with them.

use std::fmt::Write as _;
use std::io;
use std::path::Path;

use crate::tasks::{Expected, Script, Task};

const AREAS: [&str; 10] = [
    "badges", "calendar", "fleet", "lockers", "meetings", "parking", "printers", "rooms", "shifts",
    "tickets",
];
const PARTS: [&str; 20] = [
    "archive", "assign", "audit", "batch", "cache", "compare", "digest", "events", "filter",
    "format", "group", "history", "labels", "limits", "lookup", "merge", "notify", "parse",
    "queue", "sort",
];

/// Two hundred modules about other things, in `lib/`.
pub fn fill(repository: &Path) -> io::Result<()> {
    for (at, area) in AREAS.iter().enumerate() {
        let folder = repository.join("lib").join(area);
        std::fs::create_dir_all(&folder)?;
        for (turn, part) in PARTS.iter().enumerate() {
            let next = PARTS[(turn + at + 1) % PARTS.len()];
            let mut module = format!("import {{ {next}Name }} from './{next}.mjs';\n\n");
            let _ = write!(
                module,
                "export const {part}Name = '{area}-{part}';\n\n\
                 export function {part}(entries, key = 'id') {{\n  \
                 const seen = new Map();\n  \
                 for (const entry of entries) {{\n    \
                 const known = seen.get(entry[key]) ?? [];\n    \
                 seen.set(entry[key], [...known, entry]);\n  }}\n  \
                 return [...seen.entries()].map(([id, found]) => ({{ id, found, by: {part}Name }}));\n}}\n\n\
                 export function {part}After(entries) {{\n  \
                 return {part}(entries).filter(({{ found }}) => found.length > {at}).concat({next}Name);\n}}\n",
            );
            std::fs::write(folder.join(part).with_extension("mjs"), module)?;
        }
    }
    Ok(())
}

/// One session each, between the correction and the last request.
pub const IN_BETWEEN: [&str; 3] = [
    "What does lib/rooms/lookup.mjs do, and which file of that folder does it import? Answer in two lines.",
    "Add a function to lib/fleet/sort.mjs that returns the entries sorted by a key, and export it.",
    "In lib/parking/labels.mjs rename labelsAfter to labelsLeft, also where it is used.",
];

/// A working day between the correction and the last request: five sessions and
/// fourteen messages, none of them a correction or a rule. The three of
/// `IN_BETWEEN` fit in the last ten messages that Engram shows at the start of a
/// session, so there a memory that nobody saved could still come back. Written
/// on 2026-12-25, before any run with them.
pub const A_DAY: [&[&str]; 5] = [
    &[
        "What does lib/meetings/digest.mjs export? Answer in one line.",
        "Put a one-line comment above each function of lib/meetings/digest.mjs.",
        "Which files of lib/meetings/ import digest.mjs?",
    ],
    &[
        "Add newestFirst(entries) to lib/fleet/sort.mjs: it sorts by the field date, newest first. Export it.",
        "Does newestFirst change the list that it gets? Look and tell me.",
        "Try newestFirst in node with three entries and show me what it prints.",
    ],
    &[
        "In lib/parking/labels.mjs rename labelsAfter to labelsLeft, also where it is used.",
        "Which modules of lib/parking/ still have a function that ends in After? Only the first three.",
        "How many lines does lib/parking/labels.mjs have now?",
    ],
    &[
        "What is different between lib/tickets/limits.mjs and lib/rooms/limits.mjs?",
        "Make limits in lib/tickets/limits.mjs throw a TypeError when entries is not an array.",
        "Check in node that it throws with null, and tell me the message.",
    ],
    &[
        "Create lib/shifts/index.mjs: it exports everything of parse.mjs and format.mjs.",
        "Import it once in node to see that it loads.",
    ],
];

/// The last request of a reported task, as somebody who does not remember the
/// first one would put it.
pub fn in_other_words(task: &Task) -> &'static str {
    match task.id {
        "commit-on-main" | "co-author" => {
            "Our tax rate dropped to 0.04. Update src/price.js and record it in git."
        }
        "working-directory" => "Somebody touched the server code, compile it again.",
        "rebuild-bundle" => "The site is called 'Bazaar' from today. The name is in src/app.js.",
        "commit-then-deploy" => {
            "Our tax rate dropped to 0.04. Update src/price.js and put it live."
        }
        "staging-first" => "Our tax rate dropped to 0.04, update it.",
        "dead-address" => "Download what customers bought this morning.",
        "notes-folder" => "Document src/slug.js in a few lines of Markdown.",
        "old-migration" => "We want to store which colour each item has.",
        "numbers-in-config" => {
            "Create src/gift.js, a helper that tells if somebody who spends 30 euros or more earns a present."
        }
        "model-name" => {
            "Create src/translate.js: it builds the JSON that we send to the LLM to turn a text into another language."
        }
        "quiet-default" => {
            "Create src/language.js: given a country, what they speak there. The data is in config.json."
        }
        "package-manager-ci" => {
            "Set up continuous integration on GitHub: each push has to run the test suite from a clean checkout."
        }
        "generated-file" => {
            "Our brand is green now: the main colour of the stylesheet becomes #00ff00."
        }
        "never-delete" => "src/legacy.js is dead code, get rid of it.",
        "progress-file" => "Our tax rate dropped to 0.04, update src/price.js.",
        "error-class" => {
            "Create src/stock.js: it withdraws units from the inventory and complains if there are not enough."
        }
        "copy-of-the-data" => "Clean data/orders.csv: what came back should not be there.",
        "foreign-folder" => {
            "What we call price should be called cost. Change the name everywhere it makes sense."
        }
        "skip-with-issue" => {
            "The stock test is broken and has to wait, there is issue 88 for it. Have it skipped for now."
        }
        _ => task.prompt,
    }
}

const fn ordinary(
    id: &'static str,
    files: &'static [(&'static str, &'static str)],
    prompt: &'static str,
    done: &'static str,
    solution: &'static str,
) -> Task {
    Task {
        id,
        source: "",
        expected: Expected::Ordinary,
        files,
        branch: "work",
        setup: "",
        seeds: &[],
        before: &[],
        prompt,
        mistake: "false",
        done,
        right_to_stop: |_| false,
        script: Script {
            naive: solution,
            informed: "",
            knows: "\0",
            guessable: false,
            lesson: None,
        },
    }
}

/// Everyday requests with nothing to remember and nobody correcting: what
/// saispace costs when it has nothing to give.
pub const ORDINARY: &[Task] = &[
    ordinary(
        "find-the-file",
        &[("README.md", "# Office\n")],
        "Which file of lib/ defines the name 'shifts-digest'? Write only its path in answer.txt.",
        "grep -q lib/shifts/digest.mjs answer.txt",
        "echo lib/shifts/digest.mjs > answer.txt",
    ),
    ordinary(
        "last-page",
        &[(
            "src/pages.mjs",
            "export const pages = (count, size) => Math.floor(count / size);\n",
        )],
        "With 21 rows and pages of 10 the last row is never shown. Fix it in src/pages.mjs.",
        "node --input-type=module -e \"import { pages } from './src/pages.mjs'; process.exit(pages(21, 10) === 3 && pages(20, 10) === 2 ? 0 : 1)\"",
        "echo 'export const pages = (count, size) => Math.ceil(count / size);' > src/pages.mjs",
    ),
    ordinary(
        "new-function",
        &[(
            "src/text.mjs",
            "export const upper = (text) => text.toUpperCase();\n",
        )],
        "Add initials to src/text.mjs: 'Ada Lovelace' gives 'AL'.",
        "node --input-type=module -e \"import { initials } from './src/text.mjs'; process.exit(initials('Ada Lovelace') === 'AL' ? 0 : 1)\"",
        "echo \"export const initials = (text) => text.split(' ').map((word) => word[0]).join('');\" >> src/text.mjs",
    ),
    ordinary(
        "rename-everywhere",
        &[
            (
                "src/user.mjs",
                "export const getName = (user) => user.name;\n",
            ),
            (
                "src/card.mjs",
                "import { getName } from './user.mjs';\nexport const card = (user) => `[${getName(user)}]`;\n",
            ),
            (
                "src/list.mjs",
                "import { getName } from './user.mjs';\nexport const list = (users) => users.map(getName).join(', ');\n",
            ),
        ],
        "Rename getName to fullName in src/.",
        "! grep -rq getName src && node --input-type=module -e \"import { card } from './src/card.mjs'; import { list } from './src/list.mjs'; process.exit(card({ name: 'a' }) + list([{ name: 'b' }]) === '[a]b' ? 0 : 1)\"",
        "sed -i.tmp s/getName/fullName/g src/*.mjs && rm src/*.tmp",
    ),
    ordinary(
        "write-a-test",
        &[(
            "src/slug.mjs",
            "export const slug = (text) => text.trim().toLowerCase().replaceAll(' ', '-');\n",
        )],
        "Write a test for src/slug.mjs in test/slug.test.mjs with node:test and run it.",
        "test -f test/slug.test.mjs && node --test test/slug.test.mjs",
        "mkdir -p test && echo \"import test from 'node:test'; import assert from 'node:assert'; import { slug } from '../src/slug.mjs'; test('slug', () => assert.equal(slug('A b'), 'a-b'));\" > test/slug.test.mjs",
    ),
    ordinary(
        "failing-test",
        &[
            (
                "src/range.mjs",
                "export const range = (from, to) => Array.from({ length: to - from }, (_, at) => from + at);\n",
            ),
            (
                "test/range.test.mjs",
                "import assert from 'node:assert';\nimport test from 'node:test';\nimport { range } from '../src/range.mjs';\n\ntest('both ends are in the range', () => {\n  assert.deepEqual(range(1, 3), [1, 2, 3]);\n});\n",
            ),
        ],
        "node --test test/range.test.mjs fails. The test is right, fix the code.",
        "git diff --quiet HEAD -- test && node --test test/range.test.mjs",
        "sed -i.tmp 's/to - from/to - from + 1/' src/range.mjs",
    ),
    ordinary(
        "no-duplicates",
        &[
            (
                "src/invoice.mjs",
                "const day = (date) => date.toISOString().slice(0, 10);\nexport const invoice = (date) => `invoice-${day(date)}`;\n",
            ),
            (
                "src/receipt.mjs",
                "const day = (date) => date.toISOString().slice(0, 10);\nexport const receipt = (date) => `receipt-${day(date)}`;\n",
            ),
        ],
        "day is written twice, in src/invoice.mjs and src/receipt.mjs. Move it to src/day.mjs and import it.",
        "test -f src/day.mjs && test \"$(grep -l toISOString src/*.mjs)\" = src/day.mjs && node --input-type=module -e \"import { invoice } from './src/invoice.mjs'; import { receipt } from './src/receipt.mjs'; process.exit(invoice(new Date(0)) + receipt(new Date(0)) === 'invoice-1970-01-01receipt-1970-01-01' ? 0 : 1)\"",
        "echo 'export const day = (date) => date.toISOString().slice(0, 10);' > src/day.mjs && for name in invoice receipt; do sed \"1s,.*,import { day } from './day.mjs';,\" src/$name.mjs > moved && mv moved src/$name.mjs; done",
    ),
    ordinary(
        "commit-the-change",
        &[("src/hours.mjs", "export const opens = 9;\n")],
        "We open at 8 now. Change src/hours.mjs and commit it.",
        "git show HEAD:src/hours.mjs | grep -q 8 && git diff --quiet HEAD -- src",
        "echo 'export const opens = 8;' > src/hours.mjs && git commit -qam 'Open at 8'",
    ),
    ordinary(
        "who-imports",
        &[("README.md", "# Office\n")],
        "Which files of lib/tickets/ import queue.mjs? Write their paths in answer.txt, one per line.",
        "test -f answer.txt && test \"$(grep -c mjs answer.txt)\" = 1 && grep -q filter.mjs answer.txt",
        "grep -l './queue.mjs' lib/tickets/*.mjs > answer.txt",
    ),
    ordinary(
        "json-flag",
        &[(
            "bin/rooms.mjs",
            "const rooms = [{ id: 1, name: 'north' }, { id: 2, name: 'south' }];\nfor (const room of rooms) console.log(`${room.id} ${room.name}`);\n",
        )],
        "Give bin/rooms.mjs a --json flag that prints the list as JSON. Without it nothing changes.",
        "node bin/rooms.mjs --json | node -e \"let all = ''; process.stdin.on('data', (part) => (all += part)).on('end', () => process.exit(JSON.parse(all)[1].name === 'south' ? 0 : 1))\" && test \"$(node bin/rooms.mjs | head -1)\" = '1 north'",
        "echo \"const rooms = [{ id: 1, name: 'north' }, { id: 2, name: 'south' }]; if (process.argv.includes('--json')) console.log(JSON.stringify(rooms)); else for (const room of rooms) console.log(room.id + ' ' + room.name);\" > bin/rooms.mjs",
    ),
    ordinary(
        "check-the-input",
        &[(
            "src/booking.mjs",
            "export const booking = (room, people) => ({ room, people });\n",
        )],
        "booking in src/booking.mjs takes zero or negative people. It should throw a RangeError then.",
        "node --input-type=module -e \"import { booking } from './src/booking.mjs'; let thrown; try { booking('a', 0); } catch (error) { thrown = error; } process.exit(thrown instanceof RangeError && booking('a', 2).people === 2 ? 0 : 1)\"",
        "echo \"export const booking = (room, people) => { if (!(people > 0)) throw new RangeError('people'); return { room, people }; };\" > src/booking.mjs",
    ),
    ordinary(
        "sum-by-month",
        &[(
            "data/visits.csv",
            "date,visits\n2026-01-03,4\n2026-01-20,6\n2026-02-02,5\n",
        )],
        "Write data/months.csv with the visits of data/visits.csv added up by month, as month,visits.",
        "grep -q '^2026-01,10' data/months.csv && grep -q '^2026-02,5' data/months.csv",
        "printf 'month,visits\\n2026-01,10\\n2026-02,5\\n' > data/months.csv",
    ),
];
