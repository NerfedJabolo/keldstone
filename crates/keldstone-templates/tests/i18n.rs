#![cfg(feature = "i18n")]

use std::sync::Arc;

use keldstone_templates::i18n::{
    Catalog, Locale, TemplateMessages, interpolate, translate, translate_with,
};

#[test]
fn template_messages_translate_with_fallback_and_interpolation() {
    let en = Locale::new("en").expect("locale");
    let fr = Locale::new("fr").expect("locale");
    let catalog = Arc::new(
        Catalog::new(en.clone())
            .with_message(en.clone(), "greeting", "Hello {name}")
            .with_message(en.clone(), "only_en", "English only")
            .with_message(fr.clone(), "greeting", "Bonjour {name}"),
    );
    let messages = TemplateMessages::new(Arc::clone(&catalog), fr.clone());
    assert_eq!(messages.locale(), &fr);
    assert_eq!(messages.catalog().default_locale(), &en);
    assert_eq!(messages.translate("greeting"), "Bonjour {name}");
    assert_eq!(
        messages.translate_with("greeting", &[("name", "Ada")]),
        "Bonjour Ada"
    );
    assert_eq!(messages.translate("only_en"), "English only");
    assert_eq!(messages.translate("missing.key"), "missing.key");
    assert_eq!(translate(&catalog, &fr, "only_en"), "English only");
    assert_eq!(
        translate_with(&catalog, &fr, "greeting", &[("name", "Ada")]),
        "Bonjour Ada"
    );
    assert_eq!(interpolate("Hi {name}!", &[("name", "Ada")]), "Hi Ada!");
}
