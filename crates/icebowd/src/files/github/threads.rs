//! What reviewers said of the lines of a pull request, all pages of it.

use std::{future::Future, path::Path};

use anyhow::{Context, Result, bail};
use icebow_proto::ReviewThread;
use serde_json::Value;

use super::{
    gh::{ASKS_FOR, graphql, graphql_of},
    reading::{parse_comments, parse_iso_ms},
};

/// The review threads of a pull request, from `$after` on, with the last `$said` comments of each.
const THREADS_GRAPHQL: &str = "reviewThreads(first: 50, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id isResolved path line
          comments(last: $said) {
            pageInfo { hasPreviousPage startCursor }
            nodes { id body updatedAt authorAssociation author { __typename login } }
          }
        }
      }";

/// A `query` with its first review threads in it, and the last `said` comments of each.
pub(super) fn with_threads(query: &str, said: u32) -> String {
    threads_from(query, "null", said)
}

fn threads_from(query: &str, after: &str, said: u32) -> String {
    let threads = THREADS_GRAPHQL.replace("$after", after).replace("$said", &said.to_string());
    query.replace("THREADS", &threads)
}

const MORE_THREADS_GRAPHQL: &str = "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { THREADS } }
}";

/// The review threads of pull request `number` of `slug` that come `after` those read already.
pub(super) async fn more_threads(folder: &Path, slug: &str, number: u64, after: String, said: u32) -> Result<Value> {
    graphql_of(folder, slug, &threads_from(MORE_THREADS_GRAPHQL, &Value::from(after).to_string(), said), number).await
}

/// Adds to `told` the review threads GitHub left for later pages, each of which `next` asks for.
pub(super) async fn load_more_threads<F: Future<Output = Result<Value>>>(
    told: &mut Value,
    next: impl Fn(String) -> F,
) -> Result<()> {
    const THREADS: &str = "/data/repository/pullRequest/reviewThreads";
    let Some(threads) = told.pointer_mut(THREADS) else { return Ok(()) };
    while threads["pageInfo"]["hasNextPage"] == true {
        let after = threads["pageInfo"]["endCursor"].as_str().context("Missing review thread cursor.")?.to_owned();
        let mut more = next(after.clone()).await?;
        let more = more.pointer_mut(THREADS).context("Missing review threads.")?;
        if more["pageInfo"]["endCursor"] == after.as_str() {
            bail!("GitHub repeated a page of review threads.");
        }
        let found = more["nodes"].as_array_mut().context("Missing review threads.")?;
        threads["nodes"].as_array_mut().context("Missing review threads.")?.append(found);
        threads["pageInfo"] = more["pageInfo"].take();
    }
    Ok(())
}

pub(super) async fn load_older_thread_comments(folder: &Path, detail: &mut Value) -> Result<()> {
    if let Some(threads) = detail["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"].as_array_mut() {
        for thread in threads {
            let mut page = thread["comments"]["pageInfo"].clone();
            while page["hasPreviousPage"] == true {
                let cursor = page["startCursor"].as_str().context("Missing review comment cursor.")?;
                let id = thread["id"].as_str().context("Missing review thread ID.")?;
                let query = "query($id:ID!, $cursor:String!) { node(id:$id) { ... on PullRequestReviewThread { comments(last:100,before:$cursor) { pageInfo { hasPreviousPage startCursor } nodes { id body updatedAt author { login } } } } } }";
                let older = graphql(folder, query, &[("id", id), ("cursor", cursor)], None, ASKS_FOR).await?;
                let connection = &older["data"]["node"]["comments"];
                let mut nodes = connection["nodes"].as_array().context("Missing review comments.")?.clone();
                nodes.append(thread["comments"]["nodes"].as_array_mut().context("Missing thread comments.")?);
                thread["comments"]["nodes"] = Value::Array(nodes);
                let previous = &connection["pageInfo"];
                if previous["hasPreviousPage"] == true && previous["startCursor"] == cursor {
                    bail!("GitHub repeated a review comment page.");
                }
                page = previous.clone();
            }
        }
    }
    Ok(())
}

pub(super) fn graphql_threads(pr: &Value) -> Vec<ReviewThread> {
    pr["reviewThreads"]["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|t| {
            let nodes = t["comments"]["nodes"].as_array()?;
            let comments = parse_comments(nodes);
            let last = nodes.last()?;
            Some(ReviewThread {
                id: last["id"].as_str().or_else(|| t["id"].as_str())?.to_owned(),
                path: t["path"].as_str().unwrap_or_default().to_owned(),
                line: t["line"].as_u64().map(|n| n as u32),
                author: last["author"]["login"].as_str().unwrap_or_default().to_owned(),
                body: last["body"].as_str().unwrap_or_default().to_owned(),
                resolved: t["isResolved"].as_bool().unwrap_or(false),
                updated_ms: parse_iso_ms(last["updatedAt"].as_str()),
                comments,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn review_threads_past_the_first_page_are_read_too() {
        let page = |names: &[&str], end: &str, more: bool| {
            let nodes: Vec<_> = names.iter().map(|id| json!({ "id": id })).collect();
            let threads = json!({ "pageInfo": { "hasNextPage": more, "endCursor": end }, "nodes": nodes });
            json!({ "data": { "repository": { "pullRequest": { "reviewThreads": threads } } } })
        };
        let mut told = page(&["a", "b"], "2", true);
        let asked = std::cell::RefCell::new(Vec::new());
        let next = async |after: String| {
            asked.borrow_mut().push(after.clone());
            Ok(if after == "2" { page(&["c"], "3", true) } else { page(&["d"], "4", false) })
        };
        load_more_threads(&mut told, next).await.unwrap();
        let threads = &told["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"];
        let names: Vec<_> = threads.as_array().unwrap().iter().map(|thread| thread["id"].as_str().unwrap()).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
        assert_eq!(*asked.borrow(), ["2", "3"]);

        let mut told = page(&["a"], "1", true);
        assert!(load_more_threads(&mut told, async |_| Ok(page(&["a"], "1", true))).await.is_err(), "the same again");
        let mut told = page(&["a"], "1", true);
        assert!(load_more_threads(&mut told, async |_| bail!("no answer")).await.is_err(), "all or none");
    }

    #[test]
    fn graphql_threads_preserves_all_thread_comments_and_latest_summary() {
        let pr = json!({
            "reviewThreads": { "nodes": [
                {
                    "id": "t1",
                    "isResolved": false,
                    "path": "src/screens/github.rs",
                    "line": 42,
                    "comments": { "nodes": [
                        { "id": "c1", "body": "Initial question", "updatedAt": "2026-12-01T10:00:00Z", "author": { "login": "ada" } },
                        { "id": "c2", "body": "Updated with `fix`", "updatedAt": "2026-12-01T10:05:00Z", "author": { "login": "bob" } }
                    ]}
                }
            ]}
        });
        let threads = graphql_threads(&pr);
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].author, "bob");
        assert_eq!(threads[0].body, "Updated with `fix`");
        assert_eq!(threads[0].comments.len(), 2);
        assert_eq!(threads[0].comments[0].author, "ada");
        assert_eq!(threads[0].comments[1].body, "Updated with `fix`");
    }
}
