use crate::api::error::ApiResult;
use crate::api::post::PostUpdateBody;
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{DeleteBody, Form, HxRequest, Json, JsonOrMultipart, Offset, Path, Query, ResourceParams};
use crate::model::enums::{PostSafety, PostType};
use crate::model::settings::SafetyFilter;
use crate::model::tag::TagName;
use crate::resource::field::Mask;
use crate::resource::post::{Field, PostInfo};
use crate::resource::tag::MicroTag;
use crate::resource::tag_category::TagCategoryInfo;
use crate::schema::tag_name;
use crate::string::SmallString;
use crate::web::context::Context;
use crate::web::form::gallery::{BulkDeleteForm, BulkEditForm, BulkOperation, EditMode, SafetyToggleForm};
use crate::web::handler::post::MainParams;
use crate::web::pager::{Page, Pager, Scroll, ScrollParams};
use crate::web::{IntoHtmlExt, Message, Tab, WebError, WebResult, url};
use crate::{api, string, web};
use askama::Template;
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use diesel::dsl::sql;
use diesel::sql_types::{Array, Bool, Text};
use diesel::{ExpressionMethods, JoinOnDsl, PgConnection, QueryDsl, QueryResult, RunQueryDsl};
use serde::{Deserialize, Serialize};
use server_macros::Deref;
use std::borrow::Borrow;
use strum::IntoEnumIterator;
use tokio::try_join;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/posts", routing::get(gallery))
        .route("/posts/safety", routing::post(toggle_safety))
        .route("/posts/delete", routing::post(bulk_delete))
        .route("/post/{post_id}/bulk", routing::post(bulk_edit))
}

const GALLERY_FIELDS: [Field; 9] = [
    Field::Id,
    Field::Tags,
    Field::ContentUrl,
    Field::ThumbnailUrl,
    Field::Type,
    Field::Safety,
    Field::Score,
    Field::FavoriteCount,
    Field::CommentCount,
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct ListParams {
    search_text: Option<String>,
    edit: Option<EditMode>,
    bulk_tag: Option<String>,
}

impl ListParams {
    fn search_text(&self) -> &str {
        self.search_text.as_deref().unwrap_or("")
    }

    fn bulk_tag(&self) -> &str {
        self.bulk_tag.as_deref().unwrap_or("")
    }

    fn bulk_url(
        &self,
        post_id: impl Borrow<i64>,
        offset: impl Borrow<Offset>,
    ) -> Result<String, serde_urlencoded::ser::Error> {
        let location = GalleryLocation {
            params: self,
            offset: *offset.borrow(),
        };
        url::post_bulk(post_id, &location)
    }

    fn query(&self, safety: SafetyFilter) -> Option<String> {
        match (self.search_text.clone(), safety.query_filter()) {
            (Some(text), Some(filter)) => Some(format!("{text} {filter}")),
            (None, filter) => filter.map(str::to_owned),
            (text, None) => text,
        }
    }

    fn simplify(mut self) -> Self {
        if self.search_text.as_ref().is_some_and(String::is_empty) {
            self.search_text = None;
        }
        if self.edit != Some(EditMode::Tag) || self.bulk_tag.as_ref().is_some_and(|tag| tag.trim().is_empty()) {
            self.bulk_tag = None;
        }
        self
    }

    fn without_edit(&self) -> Self {
        Self {
            search_text: self.search_text.clone(),
            edit: None,
            bulk_tag: None,
        }
    }

    fn to_main_params(&self, safety: impl Borrow<SafetyFilter>) -> MainParams {
        MainParams {
            query: self.query(*safety.borrow()),
        }
    }
}

impl From<SafetyToggleForm> for ListParams {
    fn from(value: SafetyToggleForm) -> Self {
        Self {
            search_text: value.search_text,
            edit: value.edit,
            bulk_tag: value.bulk_tag,
        }
        .simplify()
    }
}

#[derive(Default)]
struct ExistingTags {
    primary_names: Vec<SmallString>,
    all_exist: bool,
}

impl ExistingTags {
    fn from_query(conn: &mut PgConnection, bulk_names: &[SmallString]) -> QueryResult<Self> {
        let aliases = diesel::alias!(tag_name as aliases);
        let primary_names = tag_name::table
            .inner_join(aliases.on(aliases.field(tag_name::tag_id).eq(tag_name::tag_id)))
            .filter(aliases.field(tag_name::name).eq_any(bulk_names))
            .filter(TagName::is_primary())
            .select(tag_name::name)
            .load(conn)?;
        let all_exist: bool = !diesel::select(
            sql::<Bool>("EXISTS (SELECT 1 FROM unnest(")
                .bind::<Array<Text>, _>(bulk_names)
                .sql(
                    ") AS input(name) WHERE NOT EXISTS
                         (SELECT 1 FROM tag_name WHERE tag_name.name = input.name::CITEXT))",
                ),
        )
        .get_result(conn)?;
        Ok(Self {
            primary_names,
            all_exist,
        })
    }

    async fn resolve(ctx: &Context, params: &ListParams) -> ApiResult<Self> {
        let bulk_tag = params.bulk_tag().to_owned();
        ctx.to_api()
            .transaction({
                move |conn, _| {
                    let bulk_names: Vec<_> = string::split_names(&bulk_tag).collect();
                    if bulk_names.is_empty() {
                        Ok(Self::default())
                    } else {
                        Self::from_query(conn, &bulk_names)
                    }
                }
            })
            .await
    }

    fn contains(&self, tag: &MicroTag) -> bool {
        self.primary_names
            .iter()
            .any(|name| name.as_str() == tag.primary_name())
    }

    fn overlaps_with(&self, post_tags: &[MicroTag]) -> bool {
        self.all_exist
            && self
                .primary_names
                .iter()
                .all(|name| post_tags.iter().any(|tag| name.as_str() == tag.primary_name()))
    }
}

async fn update_post(
    ctx: &Context,
    post: &PostInfo,
    fields: Mask<Field>,
    tags: Option<Vec<SmallString>>,
    safety: Option<PostSafety>,
) -> WebResult<PostInfo> {
    let body = PostUpdateBody {
        version: post.version()?,
        safety,
        source: None,
        description: None,
        relations: None,
        tags,
        pools: None,
        notes: None,
        flags: None,
        content_token: None,
        content_url: None,
        thumbnail_token: None,
        thumbnail_url: None,
    };
    let Json(post) =
        api::post::update(ctx.to_api(), Path(post.id()?), Query(fields.into()), JsonOrMultipart::Json(body)).await?;
    Ok(post)
}

async fn apply_bulk_edit(
    ctx: &Context,
    post_id: i64,
    params: &ListParams,
    operation: BulkOperation,
) -> WebResult<(PostInfo, ExistingTags)> {
    let fields = match operation {
        BulkOperation::Tag | BulkOperation::Untag => Mask::from(GALLERY_FIELDS),
        BulkOperation::Safety(_) => Mask::from([Field::Id, Field::Safety]),
    } | Field::Version;
    let Json(post) = api::post::get(ctx.to_api(), Path(post_id), Query(fields.into())).await?;

    match operation {
        BulkOperation::Tag => {
            ctx.verify_privilege(Action::PostBulkEditTag)?;

            let post_tags = post.tags()?;
            let tags = post_tags
                .iter()
                .map(MicroTag::primary_name)
                .map(SmallString::from)
                .chain(string::split_names(params.bulk_tag()))
                .collect();
            let post = update_post(ctx, &post, fields, Some(tags), None).await?;

            // We resolve tags after because the post update may have created tags
            let existing_tags = ExistingTags::resolve(ctx, params).await?;
            Ok((post, existing_tags))
        }
        BulkOperation::Untag => {
            ctx.verify_privilege(Action::PostBulkEditTag)?;

            let post_tags = post.tags()?;
            let existing_tags = ExistingTags::resolve(ctx, params).await?;
            let (removed_tags, kept_tags): (Vec<_>, Vec<_>) =
                post_tags.iter().partition(|tag| existing_tags.contains(tag));
            if removed_tags.is_empty() {
                return Ok((post, existing_tags));
            }

            let tags = kept_tags
                .into_iter()
                .map(MicroTag::primary_name)
                .map(SmallString::from)
                .collect();
            let post = update_post(ctx, &post, fields, Some(tags), None).await?;
            Ok((post, existing_tags))
        }
        BulkOperation::Safety(safety) => {
            ctx.verify_privilege(Action::PostBulkEditSafety)?;
            if post.safety()? == safety {
                return Ok((post, ExistingTags::default()));
            }

            let post = update_post(ctx, &post, fields, None, Some(safety)).await?;
            Ok((post, ExistingTags::default()))
        }
    }
}

async fn delete_post(ctx: &Context, post_id: i64) -> WebResult<()> {
    let Json(post) = api::post::get(ctx.to_api(), Path(post_id), Query([Field::Version].into())).await?;
    let body = DeleteBody {
        version: post.version()?,
    };
    api::post::delete(ctx.to_api(), Path(post_id), Json(body)).await?;
    Ok(())
}

#[derive(Serialize)]
struct GalleryLocation<'a> {
    #[serde(flatten)]
    params: &'a ListParams,
    #[serde(flatten)]
    offset: Offset,
}

impl<'a> GalleryLocation<'a> {
    fn new(params: &'a ListParams, offset: Offset) -> Self {
        Self { params, offset }
    }
}

struct Gallery<'a> {
    ctx: Context,
    active_tab: Tab,
    posts: Vec<PostInfo>,
    pager: Pager<'a, ListParams>,
    params: &'a ListParams,
    existing_tags: ExistingTags,
    categories: Vec<TagCategoryInfo>,
    safety: SafetyFilter,
    message: Message,
}

impl Gallery<'_> {
    fn stop_editing_url(&self) -> Result<String, serde_urlencoded::ser::Error> {
        self.pager.current_url_with(&self.params.without_edit())
    }

    fn bulk_delete_url(&self) -> Result<String, serde_urlencoded::ser::Error> {
        let location = GalleryLocation::new(self.params, self.pager.offset());
        url::posts_delete(&location)
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/post/gallery.html")]
struct GalleryTemplate<'a>(Gallery<'a>);

#[derive(Deref, Template)]
#[template(path = "pages/post/gallery.html", block = "page")]
struct GalleryFragmentTemplate<'a>(Gallery<'a>);

async fn render_gallery(
    ctx: Context,
    params: ListParams,
    offset: Offset,
    scroll: Option<Scroll>,
    jar: CookieJar,
    message: Message,
) -> WebResult<Response> {
    let safety = ctx.settings.safety_filter;
    let query = params.query(safety);
    let resource_params = Query(ResourceParams {
        query,
        fields: GALLERY_FIELDS.into(),
    });
    let page_params = Query(offset.to_page_params(ctx.settings.posts_per_page.into()));
    let posts_future = api::post::list(ctx.to_api(), resource_params, page_params);
    let categories_future = async {
        if scroll.is_none() && ctx.has_privilege(Action::TagList) {
            web::get_tag_categories(ctx.clone()).await
        } else {
            Ok(Vec::new())
        }
    };
    let (Json(response), categories) = try_join!(posts_future, categories_future)?;

    let params = params.simplify();
    let existing_tags = match params.edit {
        Some(EditMode::Tag) => ExistingTags::resolve(&ctx, &params).await?,
        _ => ExistingTags::default(),
    };
    let pager = Pager::build("posts", &params, page_params, response.total, ctx.settings.endless_scroll, scroll);
    let gallery = Gallery {
        ctx,
        active_tab: Tab::Post,
        posts: response.results,
        pager,
        params: &params,
        existing_tags,
        categories,
        safety,
        message,
    };
    match scroll {
        Some(_) => GalleryFragmentTemplate(gallery).into_response(),
        None => GalleryTemplate(gallery).into_response_with_jar(jar),
    }
}

async fn gallery(
    ctx: Context,
    Query(params): Query<ListParams>,
    Query(offset): Query<Offset>,
    Query(ScrollParams { scroll }): Query<ScrollParams>,
    jar: CookieJar,
) -> WebResult<Response> {
    let (jar, message) = match scroll {
        Some(_) => (jar, Message::None),
        None => web::redirect_message(&ctx.config, jar),
    };
    render_gallery(ctx, params, offset, scroll, jar, message).await
}

async fn toggle_safety(
    ctx: Context,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<SafetyToggleForm>,
) -> WebResult<Response> {
    let mut settings = ctx.settings;
    settings.safety_filter.toggle(form.toggle);
    let jar = web::save_settings(&ctx, jar, settings).await?;

    let url = url::posts(&ListParams::from(form))?;
    Ok(web::redirect(&ctx.config, &url, hx, jar))
}

#[derive(Template)]
#[template(path = "partials/post/thumbnail.html")]
struct ThumbnailTemplate<'a> {
    ctx: Context,
    post: PostInfo,
    params: &'a ListParams,
    existing_tags: ExistingTags,
    safety: SafetyFilter,
    offset: Offset,
}

#[derive(Template)]
#[template(path = "partials/post/safety_flipper.html")]
struct SafetyFlipperTemplate<'a> {
    post: PostInfo,
    params: &'a ListParams,
    offset: Offset,
}

#[derive(Template)]
#[template(path = "partials/message.html")]
struct MessageTemplate {
    message: Message,
}

async fn bulk_edit(
    ctx: Context,
    Path(post_id): Path<i64>,
    Query(params): Query<ListParams>,
    Query(offset): Query<Offset>,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<BulkEditForm>,
) -> WebResult<Response> {
    let params = params.simplify();
    match apply_bulk_edit(&ctx, post_id, &params, form.operation).await {
        Ok(_) if hx.full_page() => {
            let url_params = GalleryLocation::new(&params, offset);
            let url = url::posts(&url_params)?;
            Ok(web::redirect(&ctx.config, &format!("{url}#post-{post_id}"), hx, jar))
        }
        Ok((post, existing_tags)) => match form.operation {
            BulkOperation::Tag | BulkOperation::Untag => ThumbnailTemplate {
                safety: ctx.settings.safety_filter,
                ctx,
                post,
                params: &params,
                existing_tags,
                offset,
            }
            .into_response(),
            BulkOperation::Safety(_) => SafetyFlipperTemplate {
                post,
                params: &params,
                offset,
            }
            .into_response(),
        },
        Err(WebError::Api(err)) if hx.full_page() => {
            render_gallery(ctx, params, offset, None, jar, Message::error(err)).await
        }
        Err(WebError::Api(err)) => {
            let html = MessageTemplate {
                message: Message::error(err),
            }
            .into_html()?;
            let headers = [("HX-Retarget", ".messages"), ("HX-Reswap", "outerHTML show:top")];
            Ok(IntoResponse::into_response((headers, html)))
        }
        Err(err) => Err(err),
    }
}

async fn bulk_delete(
    ctx: Context,
    Query(params): Query<ListParams>,
    Query(offset): Query<Offset>,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<BulkDeleteForm>,
) -> WebResult<Response> {
    ctx.verify_privilege(Action::PostBulkEditDelete)?;
    let params = params.simplify();

    let mut deleted = 0;
    let mut first_error = None;
    for post_id in form.post {
        match delete_post(&ctx, post_id).await {
            Ok(()) => deleted += 1,
            Err(WebError::Api(err)) => {
                let message = Message::error(err);
                first_error = first_error.or(Some(message));
            }
            Err(err) => return Err(err),
        }
    }
    if let Some(message) = first_error {
        return render_gallery(ctx, params, offset, None, jar, message).await;
    }

    let url_params = GalleryLocation::new(&params, offset);
    let url = url::posts(&url_params)?;
    let message = match deleted {
        0 => return Ok(web::redirect(&ctx.config, &url, hx, jar)),
        1 => String::from("Deleted 1 post."),
        count => format!("Deleted {count} posts."),
    };
    Ok(web::redirect_with_message(&ctx.config, &url, hx, jar, &message))
}
