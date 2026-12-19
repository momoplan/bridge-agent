use std::future::Future;
use std::time::Duration;
use tokio::time::{sleep, timeout};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Goal {
    Started,
    Stopped,
}

impl Goal {
    fn budget(self) -> Duration {
        match self {
            Self::Started => Duration::from_secs(120),
            Self::Stopped => Duration::from_secs(10),
        }
    }
}

// A probe returns None on success, a diagnostic while pending, or a terminal error.
// Bound the entire wait, including an outstanding HTTP request.
pub(super) async fn wait<F, Fut>(app_id: &str, goal: Goal, probe: F) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<String>, String>>,
{
    wait_with_budget(app_id, goal, goal.budget(), probe).await
}

async fn wait_with_budget<F, Fut>(
    app_id: &str,
    goal: Goal,
    budget: Duration,
    mut probe: F,
) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<String>, String>>,
{
    let mut detail = String::from("健康检查尚未返回");
    let result = timeout(budget, async {
        while let Some(message) = probe().await? {
            detail = message;
            sleep(Duration::from_millis(250)).await;
        }
        Ok(())
    })
    .await;
    result.unwrap_or_else(|_| {
        let expected = match goal {
            Goal::Started => "健康",
            Goal::Stopped => "停止",
        };
        Err(format!(
            "等待应用进入{expected}状态超时（{} 秒）：{app_id}={detail}",
            budget.as_secs()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{pending, ready};

    #[tokio::test]
    async fn cold_start_can_finish_after_the_old_deadline() {
        assert_eq!(Goal::Stopped.budget(), Duration::from_secs(10));
        assert_eq!(Goal::Started.budget(), Duration::from_secs(120));
        let mut first = true;
        wait("slow", Goal::Started, || {
            let loading = std::mem::take(&mut first);
            async move {
                if loading {
                    sleep(Duration::from_millis(10_100)).await;
                    Ok(Some("still loading".into()))
                } else {
                    Ok(None)
                }
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn process_exit_during_start_is_terminal() {
        let mut attempts = 0;
        let error = wait("exited", Goal::Started, || {
            attempts += 1;
            ready(match attempts {
                1 => Ok(Some("unhealthy".into())),
                2 => Err("exited".into()),
                _ => panic!("retried a terminal error"),
            })
        })
        .await
        .unwrap_err();
        assert_eq!(error, "exited");
    }

    #[tokio::test]
    async fn deadline_cancels_hung_probe_and_retains_last_diagnostic() {
        let mut first = true;
        let error = wait_with_budget("hung", Goal::Started, Duration::from_secs(1), || {
            let initial = std::mem::take(&mut first);
            async move {
                if initial {
                    Ok(Some("connection refused".into()))
                } else {
                    pending().await
                }
            }
        })
        .await
        .unwrap_err();
        assert!(error.contains("hung=connection refused"));
    }
}
