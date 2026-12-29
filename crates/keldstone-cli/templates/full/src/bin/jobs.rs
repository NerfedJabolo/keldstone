use keldstone_jobs::{JobClient, JobFilter, JobId, JobStatus, JobSummary};

async fn pool() -> Result<sqlx::SqlitePool, Box<dyn std::error::Error>> {
    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    keldstone_jobs::setup_sqlite(&pool).await?;
    Ok(pool)
}

fn print_summary(job: &JobSummary) {
    println!(
        "{} {} queue={} status={} attempts={}/{} finished={:?}",
        job.id,
        job.name,
        job.queue,
        job.status,
        job.attempts,
        job.max_attempts,
        job.finished_at
    );
}

fn usage() -> &'static str {
    "usage: jobs list [--status queued|running|completed|failed|cancelled] [--queue <q>]\n\
     jobs get <id>\n\
     jobs retry <id>\n\
     jobs cancel <id>\n\
     jobs purge [--before <unix-millis>]"
}

fn required_id(args: &[String]) -> Result<JobId, Box<dyn std::error::Error>> {
    args.get(1)
        .map(|id| JobId::from(id.clone()))
        .ok_or_else(|| "missing job id".into())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let client = JobClient::sqlite(pool().await?);
    match args.first().map(String::as_str) {
        Some("list") => {
            let mut filter = JobFilter::default();
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--queue" => {
                        index += 1;
                        filter.queue = Some(
                            args.get(index)
                                .ok_or("`--queue` needs a value")?
                                .clone(),
                        );
                    }
                    "--status" => {
                        index += 1;
                        let status = args.get(index).ok_or("`--status` needs a value")?;
                        filter.status = Some(status.parse::<JobStatus>()?);
                    }
                    other => return Err(format!("unexpected list argument `{other}`").into()),
                }
                index += 1;
            }
            for job in client.list(filter).await? {
                print_summary(&job);
            }
        }
        Some("get") => {
            let id = required_id(&args)?;
            match client.get(&id).await? {
                Some(job) => print_summary(&job),
                None => return Err("job not found".into()),
            }
        }
        Some("retry") => {
            let id = required_id(&args)?;
            client.retry(&id).await?;
            println!("retried {id}");
        }
        Some("cancel") => {
            let id = required_id(&args)?;
            client.cancel(&id).await?;
            println!("cancelled {id}");
        }
        Some("purge") => {
            let before = if args.get(1).map(String::as_str) == Some("--before") {
                let millis = args
                    .get(2)
                    .ok_or("`--before` needs a value")?
                    .parse::<u64>()?;
                Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(millis))
            } else {
                None
            };
            println!("purged {}", client.purge(before).await?);
        }
        _ => return Err(usage().into()),
    }
    Ok(())
}
