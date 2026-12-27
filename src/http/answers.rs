use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use axum::{
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::problem::Problem;

const MAX_KEPT_BYTES: u64 = 64 << 20;
const MEMORY_SHARE: u64 = 32;
const LARGEST_ANSWER_SHARE: usize = 16;
const ENTRY_OVERHEAD_BYTES: usize = 512;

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
    budget: usize,
}

impl Answers {
    pub(crate) fn within(available_memory_bytes: u64) -> Arc<Self> {
        let budget = (available_memory_bytes / MEMORY_SHARE).min(MAX_KEPT_BYTES);
        Arc::new(Self {
            kept: Mutex::default(),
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
    if response.status() != StatusCode::OK {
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
    use std::sync::atomic::{AtomicUsize, Ordering};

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
    async fn a_repeated_search_gets_its_first_answer_and_a_failed_one_runs_again() {
        let router = counting(u64::MAX);
        let (_, first) = ask(&router, "GET", "/geocode?q=a").await;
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
        let (_, popular) = ask(&router, "GET", "/geocode?q=popular").await;
        let (_, once) = ask(&router, "GET", "/geocode?q=once").await;
        for other in 0..40 {
            ask(&router, "GET", &format!("/geocode?q={other}")).await;
            assert_eq!(ask(&router, "GET", "/geocode?q=popular").await.1, popular);
        }
        assert_ne!(ask(&router, "GET", "/geocode?q=once").await.1, once);
    }
}
