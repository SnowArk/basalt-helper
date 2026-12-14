//! 四语国际化支持（简体中文为源语言，含繁體中文、English、日本語）。

use cpui::i18n::Translations;

pub const LANGUAGES: &[(&str, &str)] = &[
    ("zh-CN", "简体中文"),
    ("zh-TW", "繁體中文"),
    ("en-US", "English"),
    ("ja-JP", "日本語"),
];

pub fn build_translations() -> Translations {
    Translations::new()
        .add("zh-CN", include_str!("../../locales/zh-CN/app.ftl"))
        .add("zh-TW", include_str!("../../locales/zh-TW/app.ftl"))
        .add("en-US", include_str!("../../locales/en-US/app.ftl"))
        .add("ja-JP", include_str!("../../locales/ja-JP/app.ftl"))
}

pub fn install(lang_tag: &str) {
    build_translations().install();
    if !lang_tag.trim().is_empty() {
        cpui::i18n::set_language(lang_tag);
    }
}

pub fn tr(id: &str) -> String {
    cpui::i18n::Message::new(id).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translations_are_complete() {
        let issues = build_translations().check();
        assert_eq!(issues, Vec::<String>::new(), "i18n check issues: {issues:?}");
    }
}
