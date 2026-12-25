use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Json, Offset, Query, ResourceParams};
use crate::model::enums::{ResourceOperation, ResourceType};
use crate::resource::snapshot::{Field, SnapshotInfo};
use crate::web::context::Context;
use crate::web::pager::{Page, Pager, ScrollParams};
use crate::web::{Html, IntoHtmlExt, Tab, WebResult, url};
use crate::{api, time};
use askama::Template;
use axum::{Router, routing};
use serde_json::Value;
use server_macros::Deref;
use std::num::NonZeroU64;

pub fn routes() -> Router<AppState> {
    Router::new().route("/history", routing::get(history))
}

const LIMIT: NonZeroU64 = NonZeroU64::new(25).unwrap();

fn created_properties(data: &Value) -> Vec<(&str, String)> {
    data.as_object()
        .into_iter()
        .flatten()
        .filter(|&(_, value)| *value != false)
        .map(|(property, value)| (property.as_str(), format_value(value)))
        .filter(|(_, text)| !text.is_empty())
        .collect()
}

fn changes(data: &Value) -> Vec<String> {
    data["value"]
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(property, change)| describe_change(property, change))
        .collect()
}

fn describe_change(property: &str, change: &Value) -> Vec<String> {
    let old_value = &change["old-value"];
    let new_value = &change["new-value"];
    match property {
        "checksum" => vec![String::from("Changed content")],
        "default" => {
            let description = if *new_value == true {
                "Made into default category"
            } else {
                "No longer default category"
            };
            vec![description.to_owned()]
        }
        "featured" => {
            let description = if *new_value == true {
                "Featured on front page"
            } else {
                "No longer featured on front page"
            };
            vec![description.to_owned()]
        }
        "flags" | "notes" => vec![format!("Changed {property}")],
        _ => match change["type"].as_str() {
            Some("list change") => [("Added", &change["added"]), ("Removed", &change["removed"])]
                .into_iter()
                .map(|(action, items)| (action, format_value(items)))
                .filter(|(_, items)| !items.is_empty())
                .map(|(action, items)| format!("{action} {property} ({items})"))
                .collect(),
            Some("primitive change") => {
                let (old_value, new_value) = (format_value(old_value), format_value(new_value));
                vec![format!("Changed {property} ({old_value} → {new_value})")]
            }
            _ => vec![format!("Changed {property}")],
        },
    }
}

fn format_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(_) | Value::Number(_) => value.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(values) => values.iter().map(format_value).collect::<Vec<_>>().join(", "),
        // Post notes are the only objects that appear in snapshot properties
        Value::Object(_) => format_value(&value["text"]),
    }
}

struct ListPage<'a> {
    ctx: Context,
    active_tab: Tab,
    snapshots: Vec<SnapshotInfo>,
    pager: Pager<'a, ()>,
}

#[derive(Deref, Template)]
#[template(path = "pages/snapshot/list.html")]
struct ListTemplate<'a>(ListPage<'a>);

#[derive(Deref, Template)]
#[template(path = "pages/snapshot/list.html", block = "page")]
struct ListFragmentTemplate<'a>(ListPage<'a>);

async fn history(
    ctx: Context,
    Query(offset): Query<Offset>,
    Query(ScrollParams { scroll }): Query<ScrollParams>,
) -> WebResult<Html> {
    let fields = [
        Field::User,
        Field::Operation,
        Field::Type,
        Field::Id,
        Field::Data,
        Field::Time,
    ]
    .into();

    let resource_params = Query(ResourceParams { query: None, fields });
    let page_params = Query(offset.to_page_params(LIMIT));
    let Json(response) = api::snapshot::list(ctx.to_api(), resource_params, page_params).await?;

    let pager = Pager::build("history", &(), page_params, response.total, ctx.settings.endless_scroll, scroll);
    let page = ListPage {
        ctx,
        active_tab: Tab::None,
        snapshots: response.results,
        pager,
    };
    match scroll {
        Some(_) => ListFragmentTemplate(page).into_html(),
        None => ListTemplate(page).into_html(),
    }
}
