use aiproxy_core::options::{AiProxyOptions, PixelPressOptions, SharedOptions};
use aiproxy_core::pipeline::middlewares::PixelPress;
use base64::Engine;
use serde_json::{Value, json};

use crate::support::{object, request, strings, transform, transform_text};

fn enabled() -> PixelPressOptions {
    PixelPressOptions { enabled: true, min_characters: 100, ..Default::default() }
}

fn create(options: PixelPressOptions) -> PixelPress {
    PixelPress::new(SharedOptions::new(AiProxyOptions { pixel_press: options, ..Default::default() }))
}

fn long_text() -> String {
    ["the quick brown fox jumps over the lazy dog."; 60].join("\n")
}

fn types(content: &Value) -> Vec<&str> {
    content.as_array().unwrap().iter().map(|p| p["type"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn renders_long_text_to_a_readable_png() {
    let sent = transform(&create(enabled()), request("user", &long_text())).await;
    let content = &sent["messages"][0]["content"];
    assert_eq!(types(content), ["text", "image_url"]);
    assert!(content[0]["text"].as_str().unwrap().contains("rendered as pixels"));

    let url = content[1]["image_url"]["url"].as_str().unwrap();
    let data =
        base64::engine::general_purpose::STANDARD.decode(url.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(data)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();

    // 44 columns by 60 lines at 14 px, with black text on a white page.
    assert!((300..500).contains(&info.width), "width {}", info.width);
    assert!((800..1400).contains(&info.height), "height {}", info.height);
    let dark = pixels.iter().filter(|p| **p < 100).count();
    assert!(dark > pixels.len() / 100 && dark < pixels.len() / 3, "{dark} dark pixels of {}", pixels.len());
    assert!(pixels[..info.width as usize].iter().all(|p| *p == 255));
}

#[tokio::test]
async fn the_hint_is_optional() {
    let options = PixelPressOptions { include_hint: false, ..enabled() };
    let sent = transform(&create(options), request("user", &long_text())).await;
    assert_eq!(types(&sent["messages"][0]["content"]), ["image_url"]);
}

#[tokio::test]
async fn leaves_text_alone_when_it_does_not_qualify() {
    let text = long_text();
    for (options, role) in [
        (PixelPressOptions { enabled: false, ..enabled() }, "user"),
        (PixelPressOptions { min_characters: 100_000, ..enabled() }, "user"),
        (PixelPressOptions { roles: strings(&["user"]), ..enabled() }, "system"),
    ] {
        assert_eq!(transform_text(&create(options), role, &text).await, text);
    }
}

#[tokio::test]
async fn renders_only_the_long_parts_of_a_message() {
    let request = object(json!({
        "messages": [{ "role": "user", "content": [
            { "type": "text", "text": "short leading note" },
            { "type": "text", "text": long_text() }
        ] }]
    }));
    let sent = transform(&create(enabled()), request).await;
    let content = &sent["messages"][0]["content"];
    assert_eq!(types(content), ["text", "text", "image_url"]);
    assert_eq!(content[1]["text"], "short leading note");
}
