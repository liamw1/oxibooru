use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Form, HxRequest, Json, Path, Query};
use crate::resource::pool_category::{Field, PoolCategoryInfo};
use crate::string::SmallString;
use crate::web::context::Context;
use crate::web::form::pool_category::{ListForm, Operation, Row};
use crate::web::{IntoHtmlExt, Message, Tab, WebError, WebResult, url};
use crate::{api, web};
use askama::Template;
use axum::response::Response;
use axum::{Router, routing};
use axum_extra::extract::cookie::CookieJar;
use server_macros::Deref;
use std::collections::BTreeMap;

pub fn routes() -> Router<AppState> {
    Router::new().route("/pool-categories", routing::get(list).post(list_submit))
}

pub async fn get_categories(ctx: Context) -> ApiResult<Vec<PoolCategoryInfo>> {
    const FIELDS: [Field; 2] = [Field::Name, Field::Color];

    // Return empty list here so that unprivilege users get unstyled pool instead of errors
    if !ctx.has_privilege(Action::PoolCategoryView) || !ctx.has_privilege(Action::PoolCategoryList) {
        return Ok(Vec::new());
    }
    api::pool_category::list(ctx.to_api(), Query(FIELDS.into()))
        .await
        .map(|Json(response)| response.results)
}

type SaveError = (SmallString, ApiError);

const SAVED_MESSAGE: &str = "Changes saved.";
const LIST_FIELDS: [Field; 5] = [Field::Version, Field::Name, Field::Color, Field::Usages, Field::Default];

struct ListPage {
    ctx: Context,
    active_tab: Tab,
    categories: BTreeMap<i64, Row>,
    message: Message,
    errors: Vec<SaveError>,
}

#[derive(Deref, Template)]
#[template(path = "pages/pool/categories.html")]
struct ListPageTemplate(ListPage);

#[derive(Deref, Template)]
#[template(path = "pages/pool/categories.html", block = "categories")]
struct ListFragmentTemplate(ListPage);

async fn get_rows(ctx: Context) -> WebResult<BTreeMap<i64, Row>> {
    let Json(response) = api::pool_category::list(ctx.to_api(), Query(LIST_FIELDS.into())).await?;
    ListForm::initialize(&response.results).map_err(WebError::from)
}

async fn list(ctx: Context, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    let categories = get_rows(ctx.clone()).await?;
    let (jar, message) = web::redirect_message(jar);
    let page = ListPage {
        ctx,
        active_tab: Tab::Pool,
        categories,
        message,
        errors: Vec::new(),
    };
    if hx.full_page() {
        ListPageTemplate(page).into_response_with_jar(jar)
    } else {
        ListFragmentTemplate(page).into_response_with_jar(jar)
    }
}

async fn save_rows(ctx: &Context, rows: &mut BTreeMap<i64, Row>) -> WebResult<Vec<SaveError>> {
    let mut errors = Vec::new();
    for row in rows.values_mut().filter(|row| !row.deleted) {
        let fields = Query(LIST_FIELDS.into());
        let result = if row.is_new() {
            api::pool_category::create(ctx.to_api(), fields, Json(row.to_create_body())).await
        } else if let Some(body) = row.to_update_body() {
            let path = Path(row.name.original().clone());
            api::pool_category::update(ctx.to_api(), path, fields, Json(body)).await
        } else {
            continue;
        };

        match result {
            Ok(Json(info)) => *row = Row::initialize(&info)?,
            Err(err) => errors.push((row.name.current().clone(), err)),
        }
    }

    let new_default = rows
        .iter()
        .find(|(_, row)| row.has_new_default())
        .map(|(&index, _)| index);
    if let Some(default_index) = new_default {
        let mut committed = false;
        if let Some(row) = rows.get_mut(&default_index)
            && !row.is_new()
        {
            let path = Path(row.name.original().clone());
            match api::pool_category::set_default(ctx.to_api(), path, Query(LIST_FIELDS.into())).await {
                Ok(_) => committed = true,
                Err(err) => errors.push((row.name.current().clone(), err)),
            }
        }
        for (&index, row) in rows.iter_mut() {
            row.set_default(index == default_index, committed);
        }
    }

    let mut deleted_indices = Vec::new();
    for (&index, row) in rows.iter_mut().filter(|(_, row)| row.deleted) {
        let Some(body) = row.delete_body() else {
            continue;
        };
        let path = Path(row.name.original().clone());
        match api::pool_category::delete(ctx.to_api(), path, Json(body)).await {
            Ok(_) => deleted_indices.push(index),
            Err(err) => {
                row.deleted = false;
                errors.push((row.name.current().clone(), err));
            }
        }
    }
    for index in deleted_indices {
        rows.remove(&index);
    }
    Ok(errors)
}

async fn list_submit(
    ctx: Context,
    hx: HxRequest,
    jar: CookieJar,
    Form(mut form): Form<ListForm>,
) -> WebResult<Response> {
    let mut errors = Vec::new();
    let message = match form.operation {
        Operation::Add => form.add_row(),
        Operation::Remove(index) => form.remove_row(index),
        Operation::MakeDefault(index) => form.make_default(index),
        Operation::Save => {
            errors = save_rows(&ctx, &mut form.categories).await?;
            if errors.is_empty() {
                if !hx.htmx() {
                    return Ok(web::redirect_with_message("/pool-categories", hx, jar, SAVED_MESSAGE));
                }
                form.categories = get_rows(ctx.clone()).await?;
                Message::Success(SAVED_MESSAGE.into())
            } else {
                Message::None
            }
        }
    };

    let page = ListPage {
        ctx,
        active_tab: Tab::Pool,
        categories: form.categories,
        message,
        errors,
    };
    if hx.full_page() {
        ListPageTemplate(page).into_response()
    } else {
        ListFragmentTemplate(page).into_response()
    }
}
