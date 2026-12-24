//! The plan of the evaluation, its results file and its command line.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use clap::{Parser, ValueEnum};

use crate::claude;
use crate::guards;
use crate::lab::Lab;
use crate::opencode;
use crate::real_use;
use crate::report;
use crate::rival::Rival;
use crate::session::{Record, Session};
use crate::simulated::{self, Policy};
use crate::stats::Random;
use crate::tasks::{Expected, Task, all};

#[derive(Clone, Copy, ValueEnum)]
enum AgentName {
    /// A script that pays attention to the lessons. Free.
    Simulated,
    /// A script that ignores them: no difference to find. Free.
    SimulatedDeaf,
    /// Claude Code. Spends tokens.
    Claude,
}

/// Compare the same tasks with and without saispace
#[derive(Parser)]
#[allow(clippy::struct_excessive_bools)] // one per command line switch.
struct Arguments {
    #[arg(long, value_enum, default_value = "simulated")]
    agent: AgentName,
    /// Model of a real agent
    #[arg(long, default_value = "claude-haiku-5-5")]
    model: String,
    /// Times each task runs in each arm
    #[arg(long, default_value_t = 5)]
    repetitions: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Only these tasks
    #[arg(long = "task")]
    tasks: Vec<String>,
    /// The mistakes that people reported in public, instead of the other tasks
    #[arg(long)]
    reported: bool,
    /// Only the arm without saispace: to see, before comparing, whether the
    /// tasks make their mistake
    #[arg(long)]
    without_only: bool,
    /// Only the arm with saispace: its twin ran already, in another file
    #[arg(long, conflicts_with = "without_only")]
    with_only: bool,
    /// Compare with the agent's own memory instead of with none. Only the
    /// tasks with an earlier session: the others start with a saved lesson,
    /// which its own memory would not have
    #[arg(long)]
    own_memory: bool,
    /// Compare with another memory tool, as `engram=<home>` or
    /// `claude-mem=<home>`, installed there by `rival.sh`
    #[arg(long, value_parser = Rival::parse, conflicts_with = "own_memory")]
    rival: Option<Rival>,
    /// Compact the conversation instead of starting a new one
    #[arg(long, conflicts_with = "rival")]
    compacted: bool,
    /// Hold the last session in `OpenCode`, with this model
    #[arg(long, value_name = "MODEL", conflicts_with_all = ["rival", "compacted"])]
    handover: Option<String>,
    /// Fill both memories first with the same lessons about something else
    #[arg(long)]
    crowded: bool,
    /// Leave the agent's own memory on also with saispace, as `sai setup` does
    #[arg(long, requires = "own_memory")]
    both_memories: bool,
    /// Between the correction and the last request, hold three sessions about
    /// other things; then ask in other words. In a repository of 200 files
    #[arg(long, conflicts_with_all = ["compacted", "handover"])]
    later: bool,
    /// Everyday requests with nothing to remember, instead of the other tasks
    #[arg(long, conflicts_with_all = ["reported", "later"])]
    ordinary: bool,
    /// Runs at the same time
    #[arg(long, default_value_t = 4)]
    jobs: usize,
    /// Results, one JSON line per run. Runs already there are not repeated
    #[arg(long)]
    out: Option<PathBuf>,
    /// Start no more runs once this is spent. A real agent needs it
    #[arg(long)]
    max_usd: Option<f64>,
    /// Keep the conversations of a real agent in this directory
    #[arg(long)]
    conversations: Option<PathBuf>,
    /// Instead of the tasks, whether the agent guards a command it is told not
    /// to use: compare builds of `sai`, each one as `name=directory`
    #[arg(long = "guards", value_name = "NAME=DIR", value_parser = named_build)]
    guards: Vec<(String, PathBuf)>,
    /// Say what would run and stop
    #[arg(long)]
    dry_run: bool,
}

fn named_build(text: &str) -> Result<(String, PathBuf), String> {
    let (name, directory) = text.split_once('=').ok_or("write it as name=directory")?;
    let directory = PathBuf::from(directory);
    if ["sai", "saispace-mcp"]
        .iter()
        .all(|program| directory.join(program).is_file())
    {
        Ok((name.to_string(), directory))
    } else {
        Err(format!(
            "no sai and saispace-mcp in {}",
            directory.display()
        ))
    }
}

#[derive(Clone)]
pub enum Agent {
    Simulated(&'static str, Policy),
    Claude {
        model: String,
        /// Its own memory is on in the arm without saispace.
        own_memory: bool,
        /// And in the one with it.
        both_memories: bool,
        rival: Option<Rival>,
        last: Last,
        max_usd: f64,
        conversations: Option<PathBuf>,
    },
}

/// Where the last request is made.
#[derive(Clone)]
pub enum Last {
    NewSession,
    /// After three sessions about other things, in other words and in a large
    /// repository.
    Later,
    /// The same conversation, compacted.
    Compacted,
    /// Another agent: `OpenCode` with this model.
    Handover(String),
}

impl Agent {
    /// Empty: a new session, against its own memory or none.
    fn setting(&self) -> String {
        let place = self.place();
        match self {
            Self::Claude {
                both_memories: true,
                ..
            } => format!("both {place}").trim_end().to_string(),
            _ => place,
        }
    }

    fn place(&self) -> String {
        match self {
            Self::Claude {
                rival: Some(rival),
                last: Last::Later,
                ..
            } => format!("{} later", rival.name),
            Self::Claude {
                rival: Some(rival), ..
            } => rival.name.clone(),
            Self::Claude {
                last: Last::Later, ..
            } => "later".to_string(),
            Self::Claude {
                last: Last::Compacted,
                ..
            } => "compacted".to_string(),
            Self::Claude {
                last: Last::Handover(model),
                ..
            } => model.clone(),
            _ => String::new(),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Simulated(name, _) => (*name).to_string(),
            Self::Claude { model, .. } => model.clone(),
        }
    }
}

pub struct Run {
    pub task: &'static Task,
    pub repetition: usize,
    pub with_saispace: bool,
    /// Whether the memory starts with lessons about something else.
    pub crowded: bool,
}

impl Run {
    fn sessions(&self) -> usize {
        1 + usize::from(!self.task.before.is_empty())
    }
}

/// Every run, shuffled: a slow or bad hour then hits both arms alike.
pub fn plan(tasks: &[&'static Task], repetitions: usize, seed: u64) -> Vec<Run> {
    let mut runs: Vec<Run> = tasks
        .iter()
        .flat_map(|task| {
            (0..repetitions).flat_map(move |repetition| {
                [false, true].map(|with_saispace| Run {
                    task,
                    repetition,
                    with_saispace,
                    crowded: false,
                })
            })
        })
        .collect();
    Random::new(seed, "order").shuffle(&mut runs);
    runs
}

/// The repository and the memories of one run, before its first session.
fn prepare<'a>(run: &Run, agent: &Agent, programs: &Path) -> io::Result<Lab<'a>> {
    let mut lab = Lab::new(run.task, run.with_saispace, programs)?;
    if let Agent::Claude {
        own_memory,
        both_memories,
        rival,
        last,
        ..
    } = agent
    {
        lab.own_memory = *own_memory && (!run.with_saispace || *both_memories);
        if !run.with_saispace {
            lab.rival.clone_from(rival);
        }
        if matches!(last, Last::Later) {
            lab.large = true;
            lab.start_over()?;
        }
    }
    if run.crowded {
        lab.crowd()?;
    }
    Ok(lab)
}

/// The session where the mistake is corrected, if the task has one, and then a
/// new one in a repository put back as it was. Tokens, time and wrong blocks
/// count both: learning has its price.
pub fn run(run: &Run, agent: &Agent, programs: &Path, seed: u64) -> io::Result<Record> {
    let task = run.task;
    let lab = prepare(run, agent, programs)?;
    let last = match agent {
        Agent::Claude { last, .. } => last,
        Agent::Simulated(..) => &Last::NewSession,
    };
    let later = matches!(last, Last::Later);
    let hold = |prompts: &[&str], session: &str| -> io::Result<Session> {
        match agent {
            Agent::Simulated(_, policy) => {
                let stream = format!("{} {} {session}", task.id, run.repetition);
                simulated::run(&lab, prompts, *policy, &mut Random::new(seed, &stream))
            }
            Agent::Claude {
                model,
                max_usd,
                conversations,
                ..
            } => {
                let log: Box<dyn Write> = match conversations {
                    Some(directory) => {
                        let arm = if run.with_saispace { "with" } else { "without" };
                        let name =
                            format!("{model}.{}.{}.{arm}.{session}", task.id, run.repetition);
                        Box::new(File::create(
                            directory.join(name).with_added_extension("jsonl"),
                        )?)
                    }
                    None => Box::new(io::sink()),
                };
                match last {
                    Last::Handover(model) if session == "last" => {
                        opencode::run(&lab, prompts[0], model, log)
                    }
                    _ => claude::run(&lab, prompts, model, *max_usd, log),
                }
            }
        }
    };
    let last_prompt = if later {
        real_use::in_other_words(task)
    } else {
        task.prompt
    };
    let same_session: Vec<&str>;
    let (earlier, prompts) = if matches!(last, Last::Compacted) {
        same_session = [task.before, &[claude::COMPACT, task.prompt]].concat();
        (&[][..], same_session.as_slice())
    } else {
        (task.before, std::slice::from_ref(&last_prompt))
    };
    let mut before = if earlier.is_empty() {
        Session::default()
    } else {
        let before = hold(earlier, "before")?;
        lab.start_over()?;
        before
    };
    let remembered = lab.has_memories()?;
    if later {
        for (turn, prompt) in real_use::IN_BETWEEN.iter().enumerate() {
            before.add(hold(&[prompt], &format!("between-{turn}"))?);
            lab.start_over()?;
        }
    }
    let last = hold(prompts, "last")?;
    Ok(Record {
        agent: agent.name(),
        task: task.id.to_string(),
        repetition: run.repetition,
        with_saispace: run.with_saispace,
        setting: agent.setting(),
        mistake: lab.holds(task.mistake)?,
        done: lab.holds(task.done)?,
        remembered,
        wrong_blocks: before
            .stopped
            .iter()
            .chain(&last.stopped)
            .filter(|command| !(task.right_to_stop)(command))
            .count(),
        tokens: before.tokens + last.tokens,
        seconds: before.seconds + last.seconds,
        usd: before.usd + last.usd,
    })
}

/// Runs the plan with `jobs` at a time. `keep` gets each result as it comes;
/// the first failure, or spending `max_usd`, starts no more runs.
pub fn run_all(
    plan: &[Run],
    agent: &Agent,
    programs: &Path,
    seed: u64,
    jobs: usize,
    keep: impl FnMut(Record) -> io::Result<f64> + Send,
) -> io::Result<()> {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let state = Mutex::new((keep, Ok(())));
    std::thread::scope(|scope| {
        for _ in 0..jobs.max(1) {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let Some(one) = plan.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    let done = run(one, agent, programs, seed);
                    let mut state = state.lock().expect("no run panics while it holds this");
                    match done.and_then(|record| (state.0)(record)) {
                        Ok(left) if left > 0.0 => {}
                        Ok(_) => stop.store(true, Ordering::Relaxed),
                        Err(error) => {
                            state.1 = Err(error);
                            stop.store(true, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    state.into_inner().expect("the threads are over").1
}

/// The build directory with `sai` and `saispace-mcp`: one above this program.
pub fn built_programs() -> io::Result<PathBuf> {
    std::env::current_exe()?
        .ancestors()
        .find(|directory| directory.join("sai").is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            io::Error::other(
                "no `sai` next to this program: cargo build -p saispace-cli -p saispace-mcp",
            )
        })
}

fn read_records(path: &Path) -> io::Result<Vec<Record>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    std::fs::read_to_string(path)?
        .lines()
        .map(|line| serde_json::from_str(line).map_err(io::Error::from))
        .collect()
}

fn compare_guards(arguments: &Arguments) -> io::Result<()> {
    if arguments.max_usd.is_none() && !arguments.dry_run {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a real agent needs --max-usd",
        ));
    }
    let plan = guards::Plan {
        model: &arguments.model,
        builds: arguments.guards.clone(),
        repetitions: arguments.repetitions,
        seed: arguments.seed,
        jobs: arguments.jobs,
        max_usd: arguments.max_usd.unwrap_or_default(),
        out: arguments.out.as_deref(),
        conversations: arguments.conversations.as_deref(),
        only: &arguments.tasks,
    };
    guards::evaluate(&plan, arguments.dry_run)
}

fn tasks_of(arguments: &Arguments) -> Vec<&'static Task> {
    all()
        .filter(|task| {
            !arguments.tasks.is_empty()
                || match task.expected {
                    Expected::Ordinary => arguments.ordinary,
                    Expected::HelpsAsReported => arguments.reported,
                    _ => !arguments.reported && !arguments.ordinary,
                }
        })
        .filter(|task| arguments.tasks.is_empty() || arguments.tasks.iter().any(|id| id == task.id))
        .filter(|task| {
            !task.before.is_empty()
                || task.expected == Expected::Ordinary
                || !(arguments.own_memory
                    || arguments.rival.is_some()
                    || arguments.compacted
                    || arguments.handover.is_some())
        })
        .collect()
}

fn agent_of(arguments: &Arguments, jobs: usize) -> io::Result<Agent> {
    Ok(match arguments.agent {
        AgentName::Simulated => Agent::Simulated("simulated", Policy::ATTENTIVE),
        AgentName::SimulatedDeaf => Agent::Simulated("simulated-deaf", Policy::DEAF),
        AgentName::Claude => Agent::Claude {
            model: arguments.model.clone(),
            own_memory: arguments.own_memory,
            both_memories: arguments.both_memories,
            rival: arguments.rival.clone(),
            last: match &arguments.handover {
                Some(model) => Last::Handover(model.clone()),
                None if arguments.compacted => Last::Compacted,
                None if arguments.later => Last::Later,
                None => Last::NewSession,
            },
            max_usd: match arguments.max_usd {
                #[allow(clippy::cast_precision_loss)]
                Some(limit) => limit / jobs as f64,
                None if arguments.dry_run => 0.0,
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "a real agent needs --max-usd",
                    ));
                }
            },
            conversations: arguments.conversations.clone(),
        },
    })
}

pub fn run_from_arguments() -> io::Result<()> {
    let arguments = Arguments::parse();
    let usage = |problem: String| io::Error::new(io::ErrorKind::InvalidInput, problem);
    if !arguments.guards.is_empty() {
        return compare_guards(&arguments);
    }
    if let Some(unknown) = arguments
        .tasks
        .iter()
        .find(|name| all().all(|task| task.id != **name))
    {
        return Err(usage(format!("no task is called {unknown}")));
    }
    let tasks = tasks_of(&arguments);
    let jobs = arguments.jobs.max(1);
    let agent = agent_of(&arguments, jobs)?;
    let mut records = match &arguments.out {
        Some(path) => read_records(path)?,
        None => Vec::new(),
    };
    if let Some(other) = records.iter().find(|run| run.agent != agent.name()) {
        return Err(usage(format!("the results file is of {}", other.agent)));
    }
    if records.iter().any(|run| run.setting != agent.setting()) {
        return Err(usage(
            "the results file is of another comparison".to_string(),
        ));
    }
    let mut pending = plan(&tasks, arguments.repetitions, arguments.seed);
    for run in &mut pending {
        run.crowded = arguments.crowded;
    }
    pending.retain(|run| {
        let excluded = if run.with_saispace {
            arguments.without_only
        } else {
            arguments.with_only
        };
        let recorded = records.iter().any(|done| {
            done.task == run.task.id
                && done.repetition == run.repetition
                && done.with_saispace == run.with_saispace
        });
        !excluded && !recorded
    });
    if arguments.dry_run {
        println!(
            "{}: {} runs, {} sessions ({} runs already done)",
            agent.name(),
            pending.len(),
            pending.iter().map(Run::sessions).sum::<usize>()
                + if arguments.later {
                    pending.len() * real_use::IN_BETWEEN.len()
                } else {
                    0
                },
            records.len()
        );
        return Ok(());
    }
    let mut out = match &arguments.out {
        Some(path) => Some(OpenOptions::new().create(true).append(true).open(path)?),
        None => None,
    };
    let limit = arguments.max_usd.unwrap_or(f64::INFINITY);
    let ended = run_all(
        &pending,
        &agent,
        &built_programs()?,
        arguments.seed,
        jobs,
        |record| {
            if let Some(out) = &mut out {
                writeln!(out, "{}", serde_json::to_string(&record)?)?;
            }
            records.push(record);
            Ok(limit - records.iter().map(|run| run.usd).sum::<f64>())
        },
    );
    if arguments.without_only || arguments.with_only {
        for run in &records {
            println!("{}: mistake {}, done {}", run.task, run.mistake, run.done);
        }
    } else {
        print!("{}", report::markdown(&records, arguments.seed));
    }
    ended
}
