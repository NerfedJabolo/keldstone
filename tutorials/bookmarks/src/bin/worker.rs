use keldstone_jobs::{Job, JobClient, Worker};
use keldstone_mail::{Mailer, MemoryTransport, register_mail_worker};
use serde::{Deserialize, Serialize};

use bookmarks::register_bookmark_jobs;

#[derive(Debug, Serialize, Deserialize)]
struct WelcomeJob {
    user_id: String,
}

impl Job for WelcomeJob {
    const NAME: &'static str = "welcome";
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    keldstone_jobs::setup_sqlite(&pool).await?;

    let jobs = JobClient::sqlite(pool.clone());
    let mailer = Mailer::new(MemoryTransport::new()).with_default_from("noreply@example.com");
    let worker = Worker::new(jobs.clone(), mailer.clone())
        .queues(["default", "mail"])
        .concurrency(2)
        .register::<WelcomeJob, _, _>(|_context, job| async move {
            println!("welcome job for {}", job.user_id);
            Ok(())
        });
    let worker = register_bookmark_jobs(worker);
    let worker = register_mail_worker(worker, mailer);
    // keldstone:battery-worker:start
    // keldstone:battery-worker:end
    worker
        .run_until(async {
            shutdown_signal().await;
        })
        .await?;
    Ok(())
}
