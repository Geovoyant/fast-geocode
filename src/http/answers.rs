use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
};

use axum::{
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use xxhash_rust::xxh3::xxh3_64;

use super::problem::Problem;

const MAX_KEPT_BYTES: u64 = 64 << 20;
const MEMORY_SHARE: u64 = 32;
const LARGEST_ANSWER_SHARE: usize = 16;
const ENTRY_OVERHEAD_BYTES: usize = 512;
const ASKED_SLOTS: usize = 1 << 16;

#[derive(Clone)]
struct Answer {
    headers: HeaderMap,
    body: Bytes,
}

#[derive(Default)]
struct Kept {
    recent: HashMap<Box<str>, Answer>,
    older: HashMap<Box<str>, Answer>,
    recent_bytes: usize,
}

pub(crate) struct Answers {
    kept: Mutex<Kept>,
    asked: Box<[AtomicU32]>,
    budget: usize,
}

impl Answers {
    pub(crate) fn within(available_memory_bytes: u64) -> Arc<Self> {
        let budget = (available_memory_bytes / MEMORY_SHARE).min(MAX_KEPT_BYTES);
        Arc::new(Self {
            kept: Mutex::default(),
            asked: (0..ASKED_SLOTS).map(|_| AtomicU32::new(0)).collect(),
            budget: usize::try_from(budget).unwrap_or(usize::MAX),
        })
    }

    fn get(&self, asked: &str) -> Option<Answer> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(answer) = kept.recent.get(asked) {
            return Some(answer.clone());
        }
        let (asked, answer) = kept.older.remove_entry(asked)?;
        self.keep(&mut kept, asked, answer.clone());
        Some(answer)
    }

    fn asked_again(&self, asked: &str) -> bool {
        let [slot, print] = [0, 32].map(|shift| xxh3_64(asked.as_bytes()) >> shift);
        let slot = &self.asked[slot as usize % ASKED_SLOTS];
        let print = print as u32 | 1;
        slot.swap(print, Ordering::Relaxed) == print
    }

    fn insert(&self, asked: Box<str>, answer: Answer) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        self.keep(&mut kept, asked, answer);
    }

    fn keep(&self, kept: &mut Kept, asked: Box<str>, answer: Answer) {
        let bytes = asked.len() + answer.body.len() + ENTRY_OVERHEAD_BYTES;
        if bytes > self.budget / LARGEST_ANSWER_SHARE {
            return;
        }
        if kept.recent_bytes + bytes > self.budget / 2 {
            kept.older = std::mem::take(&mut kept.recent);
            kept.recent_bytes = 0;
        }
        if kept.recent.insert(asked, answer).is_none() {
            kept.recent_bytes += bytes;
        }
    }
}

pub(crate) async fn reuse(
    State(answers): State<Arc<Answers>>,
    request: Request,
    next: Next,
) -> Response {
    let asked = match request.uri().path_and_query() {
        Some(asked) if request.method() == Method::GET => Box::from(asked.as_str()),
        _ => return next.run(request).await,
    };
    if let Some(Answer { headers, body }) = answers.get(&asked) {
        return (headers, body).into_response();
    }
    let response = next.run(request).await;
    if response.status() != StatusCode::OK || !answers.asked_again(&asked) {
        return response;
    }
    let (parts, body) = response.into_parts();
    let body = match to_bytes(body, usize::MAX).await {
        Ok(body) => body,
        Err(error) => {
            return Problem::from(crate::Error::from(std::io::Error::other(error))).into_response();
        }
    };
    answers.insert(
        asked,
        Answer {
            headers: parts.headers.clone(),
            body: body.clone(),
        },
    );
    Response::from_parts(parts, Body::from(body))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use axum::{Router, extract::RawQuery, middleware, routing::any};
    use tower::ServiceExt;

    use super::*;

    async fn ask(router: &Router, method: &str, uri: &str) -> (StatusCode, Bytes) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .expect("request");
        let response = router.clone().oneshot(request).await.expect("reply");
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, body)
    }

    fn counting(available_memory_bytes: u64) -> Router {
        let searches = Arc::new(AtomicUsize::new(0));
        Router::new()
            .route(
                "/geocode",
                any(move |RawQuery(query): RawQuery| {
                    let search = searches.fetch_add(1, Ordering::Relaxed);
                    async move {
                        let query = query.unwrap_or_default();
                        let status = if query == "q=fails" {
                            StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            StatusCode::OK
                        };
                        (status, format!("{query} {search}"))
                    }
                }),
            )
            .layer(middleware::from_fn_with_state(
                Answers::within(available_memory_bytes),
                reuse,
            ))
    }

    #[tokio::test]
    async fn a_search_asked_twice_keeps_its_answer_and_a_failed_one_runs_again() {
        let router = counting(u64::MAX);
        let (_, once) = ask(&router, "GET", "/geocode?q=a").await;
        let (_, first) = ask(&router, "GET", "/geocode?q=a").await;
        assert_ne!(first, once);
        assert_eq!(ask(&router, "GET", "/geocode?q=a").await.1, first);
        assert_ne!(ask(&router, "GET", "/geocode?q=a&lang=fr").await.1, first);
        assert_ne!(ask(&router, "POST", "/geocode?q=a").await.1, first);
        let (status, failed) = ask(&router, "GET", "/geocode?q=fails").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_ne!(ask(&router, "GET", "/geocode?q=fails").await.1, failed);
    }

    #[tokio::test]
    async fn a_full_memory_drops_the_searches_asked_longest_ago() {
        let router = counting(MEMORY_SHARE * 20 * ENTRY_OVERHEAD_BYTES as u64);
        for query in ["popular", "early"] {
            ask(&router, "GET", &format!("/geocode?q={query}")).await;
        }
        let (_, popular) = ask(&router, "GET", "/geocode?q=popular").await;
        let (_, early) = ask(&router, "GET", "/geocode?q=early").await;
        for other in 0..40 {
            for _ in 0..2 {
                ask(&router, "GET", &format!("/geocode?q={other}")).await;
            }
            assert_eq!(ask(&router, "GET", "/geocode?q=popular").await.1, popular);
        }
        assert_ne!(ask(&router, "GET", "/geocode?q=early").await.1, early);
    }
}
