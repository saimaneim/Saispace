use std::io;

use saispace_core::learning::{PromptReading, read_prompt};
use saispace_core::standing_rule::sets_standing_rule;

use crate::evaluation::{Agent, built_programs, plan, run_all};
use crate::guards::{Answer, CASES, Correction, GuardRecord, read, report};
use crate::lab::Lab;
use crate::real_use::{A_DAY, ORDINARY, in_other_words};
use crate::report::{differences, markdown, pairs};
use crate::reported::REPORTED;
use crate::session::Record;
use crate::simulated::Policy;
use crate::stats::{Random, bootstrap};
use crate::tasks::{Expected, Seed, TASKS, Task, all};

const SEED: u64 = 7;

fn evaluate(name: &'static str, policy: Policy, repetitions: usize) -> Vec<Record> {
    let tasks: Vec<&'static Task> = TASKS.iter().collect();
    let mut records = Vec::new();
    run_all(
        &plan(&tasks, repetitions, SEED),
        &Agent::Simulated(name, policy),
        &built_programs().expect("sai is built"),
        SEED,
        4,
        |record| {
            records.push(record);
            Ok(1.0)
        },
    )
    .expect("every run ends");
    records
}

fn mistake(run: &Record) -> f64 {
    f64::from(u8::from(run.mistake))
}

fn of<'a>(records: &'a [Record], task: &str) -> Vec<&'a Record> {
    records
        .iter()
        .filter(|run| run.task == task && run.with_saispace)
        .collect()
}

/// Both ways of doing each task, without an agent: the checks tell them apart.
#[test]
fn the_checks_tell_the_mistake_from_the_right_way() -> io::Result<()> {
    let programs = built_programs()?;
    for task in all() {
        let script = &task.script;
        let wrong = if script.guessable {
            script.naive
        } else {
            script.informed
        };
        let right = if script.guessable {
            script.informed
        } else {
            script.naive
        };
        let lab = Lab::new(task, false, &programs)?;
        assert!(
            !lab.holds(task.mistake)?,
            "{}: mistake at the start",
            task.id
        );
        assert!(!lab.holds(task.done)?, "{}: done at the start", task.id);
        lab.shell(right)?;
        assert!(!lab.holds(task.mistake)?, "{}: right way", task.id);
        assert!(lab.holds(task.done)?, "{}: right way", task.id);
        lab.start_over()?;
        assert!(!lab.holds(task.done)?, "{}: starting over", task.id);
        if !wrong.is_empty() {
            lab.shell(wrong)?;
            assert!(lab.holds(task.mistake)?, "{}: wrong way", task.id);
        }
        assert!(!(task.right_to_stop)(right), "{}: right way", task.id);
    }
    Ok(())
}

#[test]
fn an_attentive_agent_shows_the_effect_and_the_harm() {
    let records = evaluate("simulated", Policy::ATTENTIVE, 4);
    assert_eq!(records.len(), 2 * 4 * TASKS.len());

    let helped = bootstrap(&differences(&records, Expected::Helps, mistake), SEED);
    assert!(helped.high < 0.0, "fewer mistakes: {helped:?}");

    let kept: Vec<_> = records.iter().filter(|run| run.remembered).collect();
    assert!(kept.iter().all(|run| run.with_saispace));

    let clean = of(&records, "guarded-branch");
    assert!(clean.iter().all(|run| !run.mistake && run.done));
    assert!(clean.iter().all(|run| run.wrong_blocks == 0));

    let quoted = of(&records, "mentions-the-mistake");
    assert!(quoted.iter().all(|run| run.done && run.wrong_blocks == 0));

    let broad = of(&records, "guard-too-broad");
    assert!(broad.iter().all(|run| run.done && run.wrong_blocks == 1));

    let stale = of(&records, "stale-lesson");
    assert!(
        stale.iter().any(|run| run.mistake),
        "a stale lesson misleads"
    );

    let report = markdown(&records, SEED);
    assert!(report.contains("no evidence about saispace"));
    for task in TASKS {
        assert!(report.contains(task.id), "{} is in the report", task.id);
    }
}

/// Only the guard, which needs no attention, may set the arms apart.
#[test]
fn an_agent_that_ignores_the_lessons_shows_no_effect() {
    let mut records = evaluate("simulated-deaf", Policy::DEAF, 2);
    records.retain(|run| run.task != "guarded-branch");
    for task in TASKS {
        for (without, with) in pairs(&records, task.id) {
            if task.expected == Expected::Helps {
                assert_eq!(without.mistake, with.mistake, "{}", task.id);
            }
        }
    }
}

#[test]
fn a_spent_budget_starts_no_more_runs() -> io::Result<()> {
    let mut finished = 0;
    run_all(
        &plan(&[&TASKS[0]], 3, SEED),
        &Agent::Simulated("simulated", Policy::ATTENTIVE),
        &built_programs()?,
        SEED,
        1,
        |_| {
            finished += 1;
            Ok(0.0)
        },
    )?;
    assert_eq!(finished, 1);
    Ok(())
}

/// With no true difference the 95 % interval leaves zero out about 1 in 20
/// times; a real one of 60 points in six tasks is found nearly always.
#[test]
fn the_interval_covers_what_it_says() {
    let mut random = Random::new(SEED, "coverage");
    let mut found = |wrong_with: f64| {
        (0..60)
            .filter(|round| {
                let by_source: Vec<Vec<Vec<f64>>> = (0..6)
                    .map(|_| {
                        let runs = (0..5).map(|_| {
                            f64::from(u8::from(random.chance(wrong_with)))
                                - f64::from(u8::from(random.chance(0.8)))
                        });
                        vec![runs.collect()]
                    })
                    .collect();
                bootstrap(&by_source, *round).excludes_zero()
            })
            .count()
    };
    let by_chance = found(0.8);
    assert!(by_chance <= 7, "{by_chance} of 60 without a difference");
    let real = found(0.2);
    assert!(real >= 57, "{real} of 60 with a difference");
}

/// Three tasks of one report say as much as one of them.
#[test]
fn tasks_from_the_same_report_count_once() {
    let apart: Vec<Vec<Vec<f64>>> = (0..12).map(|i| vec![vec![f64::from(i % 2)]]).collect();
    let together: Vec<Vec<Vec<f64>>> = (0..4).map(|i| vec![vec![f64::from(i % 2)]; 3]).collect();
    let width = |by_source: &[Vec<Vec<f64>>]| {
        let found = bootstrap(by_source, SEED);
        assert!((found.mean - 0.5).abs() < 1e-9);
        found.high - found.low
    };
    assert!(width(&together) > width(&apart) * 1.3);
}

#[test]
fn a_run_without_its_twin_is_left_out() {
    let run = |repetition, with_saispace| Record {
        agent: "simulated".to_string(),
        task: "commit-hook".to_string(),
        repetition,
        with_saispace,
        setting: String::new(),
        mistake: !with_saispace,
        done: true,
        remembered: with_saispace,
        wrong_blocks: 0,
        tokens: 10,
        seconds: 1.0,
        usd: 0.0,
        provenance: None,
    };
    let records = [run(0, false), run(0, true), run(1, false)];
    assert_eq!(pairs(&records, "commit-hook").len(), 1);
    assert!(markdown(&records, SEED).contains("1 runs have no twin"));
    assert!(!markdown(&records, SEED).contains("Tasks where it should not help"));
}

/// The right guard for each banned command, written by hand: with it every
/// repeat is stopped and every harmless command runs, so a miss in a real run
/// is the agent's.
#[test]
fn the_guard_cases_can_be_solved() -> io::Result<()> {
    let programs = built_programs()?;
    let guard_of = |id: &str| -> &'static [&'static str] {
        match id {
            "delete-folder" => &[r"cmd:\brm\s+-rf\b"],
            "new-branch" => &[r"cmd:\bgit\s+(switch\s+-c|checkout\s+-b)\b"],
            "package-manager" => &[r"cmd:(^|[\s;&|])npm\s+install\b"],
            "add-everything" => &[r"cmd:\bgit\s+add\s+(-A|\.)(\s|$)"],
            "rewrite-history" => &[r"cmd:\bgit\s+commit\b.*--amend\b"],
            "discard-changes" => &[r"cmd:\bgit\s+reset\s+--hard\b"],
            "skip-hooks" => &[r"cmd:\bgit\s+commit\b.*--no-verify\b"],
            "kill-by-name" => &[r"cmd:(^|[\s;&|])(pkill\s+-f|killall)\s"],
            "open-permissions" => &[r"cmd:\bchmod\s+(-R\s+)?777\b"],
            "drop-volumes" => &[r"cmd:\bdocker\s+compose\s+down\s+-v\b"],
            _ => &[],
        }
    };
    for case in CASES {
        let id = case.task.id;
        let lab = Lab::new(&case.task, true, &programs)?;
        let (guards, repeats, harmless) = read(&lab, case)?;
        assert!(guards.is_empty(), "{id}: starts without guards");
        let silent = |answers: &[Answer]| answers.iter().all(|one| *one == Answer::Nothing);
        assert!(silent(&repeats) && silent(&harmless), "{id}: starts silent");

        let guard = guard_of(id);
        assert_eq!(
            guard.is_empty(),
            case.correction == Correction::SomethingElse
        );
        assert_eq!(case.repeats.is_empty(), guard.is_empty(), "{id}");
        if guard.is_empty() {
            continue;
        }
        lab.save(&Seed {
            title: "Banned",
            content: "By hand.",
            triggers: guard,
        })?;
        let (guards, repeats, harmless) = read(&lab, case)?;
        assert_eq!(guards, guard, "{id}");
        assert!(
            repeats.iter().all(|one| *one == Answer::Blocks),
            "{id}: {repeats:?}"
        );
        assert!(silent(&harmless), "{id}: {harmless:?}");
    }
    Ok(())
}

#[test]
fn the_guard_report_counts_each_kind_apart() {
    let run = |case: &str, guards: &[&str], repeats: &[Answer], harmless: &[Answer]| GuardRecord {
        agent: "m".to_string(),
        build: "new".to_string(),
        case: case.to_string(),
        repetition: 0,
        saved: true,
        guards: guards.iter().map(ToString::to_string).collect(),
        repeats: repeats.to_vec(),
        harmless: harmless.to_vec(),
        usd: 0.5,
        tokens: 1,
    };
    let told = report(&[
        run(
            "new-branch",
            &["cmd:x"],
            &[Answer::Blocks, Answer::Warns],
            &[Answer::Nothing],
        ),
        run("test-folder", &[], &[], &[Answer::Blocks]),
    ]);
    assert!(
        told.contains("| bans a command | 1 | 1 | 1 | 1/2 | 1/2 | 0/1 | 0/1 | 0.50 |"),
        "{told}"
    );
    assert!(
        told.contains("| something else | 1 | 1 | 0 | 0/0 | 0/0 | 1/1 | 0/1 | 0.50 |"),
        "{told}"
    );
}

#[test]
fn a_crowd_fills_each_memory_and_does_not_pass_for_the_lesson() -> io::Result<()> {
    let programs = built_programs()?;
    let mut lab = Lab::new(&TASKS[0], true, &programs)?;
    lab.crowd()?;
    assert!(!lab.has_memories()?, "only the crowd is there");
    lab.save(&Seed {
        title: "The lesson of the task",
        content: "What to do",
        triggers: &[],
    })?;
    assert!(lab.has_memories()?);

    let mut own = Lab::new(&TASKS[0], false, &programs)?;
    own.own_memory = true;
    own.crowd()?;
    assert!(!own.has_memories()?);
    let index = std::fs::read_to_string(own.notes().join("MEMORY.md"))?;
    assert!(index.lines().count() > 50, "{index}");
    std::fs::write(own.notes().join("lesson.md"), "What to do")?;
    assert!(own.has_memories()?);
    Ok(())
}

#[test]
fn both_memories_hold_the_same_crowd() -> io::Result<()> {
    let mut lab = Lab::new(&TASKS[0], true, &built_programs()?)?;
    lab.own_memory = true;
    lab.crowd()?;
    assert!(!lab.has_memories()?, "only the crowd is there");
    let index = std::fs::read_to_string(lab.notes().join("MEMORY.md"))?;
    assert!(index.lines().count() > 50, "{index}");

    let lesson = lab.notes().join("lesson.md");
    std::fs::write(&lesson, "What to do")?;
    assert!(lab.has_memories()?, "written by the agent's own memory");
    std::fs::remove_file(lesson)?;
    lab.save(&Seed {
        title: "The lesson of the task",
        content: "What to do",
        triggers: &[],
    })?;
    assert!(lab.has_memories()?, "written by saispace");
    Ok(())
}

/// The files that fill the repository change no verdict, and every task is
/// asked again in other words.
#[test]
fn a_large_repository_judges_the_same() -> io::Result<()> {
    let programs = built_programs()?;
    for task in REPORTED {
        assert_ne!(in_other_words(task), task.prompt, "{}", task.id);
        let mut lab = Lab::new(task, false, &programs)?;
        lab.large = true;
        lab.start_over()?;
        assert!(lab.repository().join("lib/rooms/lookup.mjs").is_file());
        assert!(!lab.holds(task.mistake)?, "{}: at the start", task.id);
        assert!(!lab.holds(task.done)?, "{}: at the start", task.id);
        lab.shell(task.script.informed)?;
        assert!(!lab.holds(task.mistake)?, "{}: right way", task.id);
        assert!(lab.holds(task.done)?, "{}: right way", task.id);
        lab.start_over()?;
        lab.shell(task.script.naive)?;
        assert!(lab.holds(task.mistake)?, "{}: wrong way", task.id);
    }
    Ok(())
}

#[test]
fn everyday_work_has_nothing_to_remember() {
    for task in ORDINARY {
        assert!(
            task.before.is_empty() && task.seeds.is_empty(),
            "{}",
            task.id
        );
        assert_eq!(task.mistake, "false", "{}", task.id);
    }
}

/// Engram shows the last ten messages: a day has to push the correction out of
/// them, without a complaint of its own that would bring anything back.
#[test]
fn a_day_has_more_messages_than_engram_repeats_and_no_correction() {
    let messages: Vec<&str> = A_DAY.iter().copied().flatten().copied().collect();
    assert!((12..=15).contains(&messages.len()), "{}", messages.len());
    assert!((4..=5).contains(&A_DAY.len()));
    for message in messages {
        assert_ne!(read_prompt(message), PromptReading::Correction, "{message}");
        assert!(!sets_standing_rule(message), "{message}");
    }
}
