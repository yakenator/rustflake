//! Connection pool: the client has no pool of its own (that choice belongs to the app). This example builds a small
//! one with tokio alone — a real app can hand `Connection::connect` to a pool crate such as deadpool or bb8.
//!
//! 연결 풀 예시: 클라이언트는 풀을 두지 않는다. 여기서는 tokio 만으로 작은 풀을 만든다 — 실제 앱은 deadpool·bb8 같은
//! 풀 크레이트에 `Connection::connect` 를 넘기면 된다.

mod support;

use std::sync::Arc;

use rustflake_client::{params, Config, Connection};
use tokio::sync::{Mutex, Semaphore};

/// 연결 최대 `size` 개를 나눠 쓰는 풀.
struct Pool {
    config: Config,
    idle: Mutex<Vec<Connection>>,
    permits: Semaphore,
}

impl Pool {
    fn new(config: Config, size: usize) -> Arc<Self> {
        Arc::new(Pool {
            config,
            idle: Mutex::new(Vec::new()),
            permits: Semaphore::new(size),
        })
    }

    async fn with<T>(
        &self,
        f: impl AsyncFnOnce(&Connection) -> rustflake_client::Result<T>,
    ) -> rustflake_client::Result<T> {
        let _permit = self.permits.acquire().await.expect("pool is open");
        let conn = match self.idle.lock().await.pop() {
            Some(c) => c,
            None => Connection::connect(self.config.clone()).await?,
        };
        let out = f(&conn).await;
        self.idle.lock().await.push(conn);
        out
    }

    async fn close(&self) {
        for c in self.idle.lock().await.drain(..) {
            let _ = c.close().await;
        }
    }
}

#[tokio::main]
async fn main() -> rustflake_client::Result<()> {
    let pool = Pool::new(support::config_from_env(), 4);
    let mut tasks = Vec::new();
    for i in 0..16 {
        let pool = pool.clone();
        tasks.push(tokio::spawn(async move {
            pool.with(async |c| {
                c.query("SELECT ? * 2", params![i])
                    .await
                    .map(|r| r.scalar().cloned())
            })
            .await
        }));
    }
    for t in tasks {
        println!("{:?}", t.await.expect("task")?);
    }
    pool.close().await;
    Ok(())
}
