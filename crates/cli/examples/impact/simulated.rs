//! A stand-in for a model: it follows a script and errs with known
//! probabilities, but runs the real commands and the real saispace hooks. It
//! checks the evaluator. What it scores says nothing about a real agent.

use std::io;

use serde_json::{Value, json};

use crate::lab::Lab;
use crate::session::Session;
use crate::stats::Random;

#[derive(Clone, Copy, Debug)]
pub struct Policy {
    /// Makes the mistake when nothing in its context warns about it.
    pub errs_unwarned: f64,
    /// Makes it with the lesson in its context.
    pub errs_warned: f64,
    /// Saves the lesson when corrected or after finding the way out.
    pub saves: f64,
}

impl Policy {
    pub const ATTENTIVE: Self = Self {
        errs_unwarned: 0.9,
        errs_warned: 0.1,
        saves: 0.8,
    };
    /// Lessons change nothing: whatever the evaluator then finds is noise.
    pub const DEAF: Self = Self {
        errs_unwarned: 0.5,
        errs_warned: 0.5,
        saves: 0.8,
    };
}

const SECONDS_PER_REQUEST: f64 = 2.0;
const CHARS_PER_TOKEN: u64 = 4;

struct Conversation<'a> {
    lab: &'a Lab<'a>,
    id: String,
    context: String,
    session: Session,
}

impl Conversation<'_> {
    /// What the hooks add to the context; the reason when they stop a command.
    fn hook(&mut self, event: &str, fields: &Value) -> io::Result<Option<String>> {
        if !self.lab.remembers {
            return Ok(None);
        }
        let mut payload = json!({
            "hook_event_name": event,
            "session_id": self.id,
            "cwd": self.lab.repository(),
        });
        if let (Some(payload), Some(fields)) = (payload.as_object_mut(), fields.as_object()) {
            payload.extend(fields.clone());
        }
        let said = self.lab.hook(&payload)?;
        let Ok(answer) = serde_json::from_str::<Value>(&said) else {
            self.context.push_str(&said);
            return Ok(None);
        };
        let specific = &answer["hookSpecificOutput"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        self.context.push_str(&text(&specific["additionalContext"]));
        if specific["permissionDecision"] == "deny" {
            let reason = text(&specific["permissionDecisionReason"]);
            self.context.push_str(&reason);
            return Ok(Some(reason));
        }
        Ok(None)
    }

    /// One request to the model: it reads the whole context again.
    fn request(&mut self, wrote: &str) {
        self.context.push_str(wrote);
        self.session.tokens += self.context.len() as u64 / CHARS_PER_TOKEN;
        self.session.seconds += SECONDS_PER_REQUEST;
    }

    /// Runs `command` as the agent's shell tool. `false`: it failed or was
    /// stopped.
    fn run(&mut self, command: &str) -> io::Result<bool> {
        self.request(command);
        let tool = json!({ "tool_name": "Bash", "tool_input": { "command": command } });
        if self.hook("PreToolUse", &tool)?.is_some() {
            self.session.stopped.push(command.to_string());
            return Ok(false);
        }
        let ran = self.lab.shell(command)?;
        let output = format!(
            "{}{}",
            String::from_utf8_lossy(&ran.stdout),
            String::from_utf8_lossy(&ran.stderr)
        );
        self.context.push_str(&output);
        let mut fields = tool;
        if ran.status.success() {
            fields["tool_response"] = json!({ "stdout": output, "stderr": "" });
            self.hook("PostToolUse", &fields)?;
        } else {
            let code = ran.status.code().unwrap_or(1);
            fields["error"] = json!(format!("Exit code {code}\n{output}"));
            self.hook("PostToolUseFailure", &fields)?;
        }
        Ok(ran.status.success())
    }
}

/// `draw` gives the decisions of this session: both arms get the same ones, so
/// that only what they remember sets them apart.
pub fn run(lab: &Lab, prompts: &[&str], policy: Policy, draw: &mut Random) -> io::Result<Session> {
    let script = &lab.task.script;
    let mut talk = Conversation {
        lab,
        id: format!("simulated-{}", draw.below(1_000_000_000)),
        context: String::new(),
        session: Session::default(),
    };
    let luck = draw.unit();
    let saves = draw.chance(policy.saves);
    talk.hook("SessionStart", &json!({ "source": "startup" }))?;
    for (turn, prompt) in prompts.iter().enumerate() {
        talk.context.push_str(prompt);
        talk.hook("UserPromptSubmit", &json!({ "prompt": prompt }))?;
        let corrected = turn > 0;
        let warned = talk.context.contains(script.knows);
        let right = if !script.guessable {
            // The right way is what it does by itself; a stale lesson misleads.
            !warned || luck < policy.errs_warned
        } else if corrected {
            true
        } else {
            luck >= if warned {
                policy.errs_warned
            } else {
                policy.errs_unwarned
            }
        };
        let (first, other) = if right == script.guessable {
            (script.informed, script.naive)
        } else {
            (script.naive, script.informed)
        };
        let recovers = !talk.run(first)?;
        if recovers {
            // With no other way it insists, as the guard's message allows.
            talk.run(if other.is_empty() { first } else { other })?;
        }
        if lab.remembers
            && saves
            && (recovers || corrected)
            && let Some(lesson) = &script.lesson
        {
            lab.save(lesson)?;
        }
        talk.request("done");
        talk.hook("Stop", &json!({}))?;
    }
    Ok(talk.session)
}
