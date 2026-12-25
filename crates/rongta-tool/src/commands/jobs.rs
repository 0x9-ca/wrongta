//! `jobs`: the documents in the Rongta print queues.

use rongta_app::diagnose::span;
use rongta_app::jobs::{self, Job, Queue};

use crate::cli::{JobChoice, JobsAction, OneQueue};
use crate::error::{admin_hint, Failure, Outcome};
use crate::json::{object, Json};
use crate::output::{self, note, out, warning};
use crate::queues::rongta_queues;

pub(crate) fn jobs(action: Option<&JobsAction>) -> Outcome {
    match action {
        None => list(&OneQueue::default()),
        Some(JobsAction::List(choice)) => list(choice),
        Some(JobsAction::Cancel(choice)) => change(choice, "cancelled", jobs::cancel),
        Some(JobsAction::Pause(choice)) => change(choice, "paused", jobs::pause),
        Some(JobsAction::Resume(choice)) => change(choice, "resumed", jobs::resume),
        Some(JobsAction::Restart(choice)) => change(choice, "restarted", jobs::restart),
    }
}

/// Show the documents of the chosen queue, else of all Rongta queues.
fn list(choice: &OneQueue) -> Outcome {
    let known = rongta_queues()?;
    let names = match choice.name(&known)? {
        Some(name) => vec![name],
        None => known
            .into_iter()
            .filter(|q| q.rongta)
            .map(|q| q.name)
            .collect(),
    };
    let all = jobs::queues()?;
    let queues: Vec<&Queue> = all.iter().filter(|q| names.contains(&q.name)).collect();
    if queues.is_empty() {
        out!("no Rongta print queues installed");
    }
    let now = jobs::now();
    let mut list = Vec::new();
    let mut failed = Vec::new();
    for queue in queues {
        out!("{}", queue_line(queue));
        let documents = jobs::list(&queue.name);
        for job in documents.iter().flatten() {
            out!("  {}", job_line(job, queue.is_paused(), now));
        }
        list.push(object! {
            "name" => &queue.name,
            "ports" => queue.ports.clone(),
            "paused" => queue.is_paused(),
            "offline" => queue.is_offline(),
            "problems" => queue.problems(),
            "documents" => documents.as_ref().ok().map(|documents| {
                let json = |job| job_json(job, queue.is_paused(), now);
                documents.iter().map(json).collect::<Vec<_>>()
            }),
        });
        if let Err(e) = documents {
            failed.push(format!(
                "the documents of {:?} could not be read: {e}",
                queue.name
            ));
        }
    }
    output::document(object! { "queues" => list });
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("\n").into())
    }
}

fn queue_line(queue: &Queue) -> String {
    let mut parts = vec![match queue.jobs {
        0 => "no documents".to_string(),
        1 => "1 document".to_string(),
        n => format!("{n} documents"),
    }];
    parts.extend(queue.is_paused().then(|| "paused".to_string()));
    parts.extend(queue.is_offline().then(|| "offline".to_string()));
    parts.extend(queue.problems().into_iter().map(String::from));
    format!(
        "{}  ({})  {}",
        queue.name,
        queue.ports.join(", "),
        parts.join(", ")
    )
}

fn job_line(job: &Job, queue_paused: bool, now: i64) -> String {
    let mut line = format!(
        "{:>5}  {:?}  {}",
        job.id,
        job.document,
        job.describe(queue_paused)
    );
    if let Some(age) = job.age(now) {
        line.push_str(&format!(", sent {} ago", span(age)));
    }
    if !job.user.is_empty() {
        line.push_str(&format!(" by {}", job.user));
    }
    line
}

fn job_json(job: &Job, queue_paused: bool, now: i64) -> Json {
    object! {
        "id" => job.id,
        "document" => &job.document,
        "user" => &job.user,
        "submitted" => job.submitted,
        "age_seconds" => job.age(now).and_then(|age| i64::try_from(age.as_secs()).ok()),
        "position" => job.position,
        "pages" => job.pages,
        "pages_printed" => job.pages_printed,
        "state" => job.state(queue_paused).words(),
        "description" => job.describe(queue_paused),
        "problems" => job.problems(),
    }
}

fn change(choice: &JobChoice, done: &str, action: fn(&str, u32) -> Result<(), String>) -> Outcome {
    // Numbers are unique only within a queue.
    let no_queue =
        || Failure::usage("nothing was changed: name the queue after the number of the document");
    if !choice.queue.is_given() {
        return Err(no_queue());
    }
    let queue = choice.queue.name(&rongta_queues()?)?.ok_or_else(no_queue)?;
    let id = choice.document;
    // Read before the change: afterwards the document may be gone.
    let job = jobs::list(&queue)?
        .into_iter()
        .find(|job| job.id == id)
        .ok_or_else(|| {
            format!(
                "queue {queue:?} has no document {id}. `wrongta-tool jobs` shows the documents and \
                 their numbers"
            )
        })?;
    action(&queue, id).map_err(|e| admin_hint(e.into()))?;
    note!("{done} document {id} ({:?}) in {queue}", job.document);
    if done == "cancelled" {
        if let Some(note) = job.cancel_note() {
            warning!("{note}");
        }
    }
    output::document(object! { "queue" => queue, "document" => id, "action" => done });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_and_its_queue_fit_on_one_line_each() {
        let queue = Queue {
            name: "Till".into(),
            ports: vec!["USB001".into()],
            jobs: 2,
            status: 1,
            ..Queue::default()
        };
        assert_eq!(queue_line(&queue), "Till  (USB001)  2 documents, paused");
        let job = Job {
            id: 12,
            document: "bill.pdf".into(),
            user: "anna".into(),
            submitted: Some(1_000),
            ..Job::default()
        };
        assert_eq!(
            job_line(&job, false, 1_180),
            "   12  \"bill.pdf\"  waiting, sent 3 minutes ago by anna"
        );
        let json = job_json(&job, true, 1_180).to_string();
        assert!(json.contains("\"state\":\"paused\"") && json.contains("\"age_seconds\":180"));
        // Without a time or a user the line just ends earlier.
        let job = Job {
            submitted: None,
            user: String::new(),
            ..job
        };
        assert_eq!(job_line(&job, false, 1_180), "   12  \"bill.pdf\"  waiting");
    }
}
