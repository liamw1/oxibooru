use crate::model::settings::{BrowsingSettings, PostsPerPage, Theme};
use crate::web::form;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SettingsForm {
    theme: Theme,
    posts_per_page: PostsPerPage,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    keyboard_shortcuts: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    upscale_small_posts: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    endless_scroll: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    post_flow: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    transparency_grid: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    tag_suggestions: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    autoplay_videos: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    underscores_as_spaces: bool,
}

impl SettingsForm {
    pub fn apply(self, settings: BrowsingSettings) -> BrowsingSettings {
        BrowsingSettings {
            theme: self.theme,
            fit_mode: settings.fit_mode,
            safety_filter: settings.safety_filter,
            posts_per_page: self.posts_per_page,
            keyboard_shortcuts: self.keyboard_shortcuts,
            upscale_small_posts: self.upscale_small_posts,
            endless_scroll: self.endless_scroll,
            post_flow: self.post_flow,
            transparency_grid: self.transparency_grid,
            tag_suggestions: self.tag_suggestions,
            autoplay_videos: self.autoplay_videos,
            underscores_as_spaces: self.underscores_as_spaces,
        }
    }
}
