use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use async_trait::async_trait;
use base64::Engine;
use serde_json::{Value, json};

use super::{has_role, length, role_names};
use crate::error::{ProxyError, internal};
use crate::options::{PixelPressOptions, SharedOptions};
use crate::pipeline::{ChatContext, ChatMiddleware, Next};

const HINT: &str = "The following image contains text rendered as pixels to save tokens. Read every character in the \
                    image exactly as if it were part of this message.";
const PADDING: f32 = 8.0;

/// Renders long texts into an image, which costs a vision model a fixed number of tokens. Lossy,
/// because the model has to read the pixels.
pub struct PixelPress {
    options: SharedOptions,
}

impl PixelPress {
    pub fn new(options: SharedOptions) -> Self {
        Self { options }
    }
}

#[async_trait]
impl ChatMiddleware for PixelPress {
    fn name(&self) -> &'static str {
        "PixelPress"
    }

    fn description(&self) -> String {
        let options = &self.options.read().pixel_press;
        format!(
            "Renders {} text longer than {} characters into a PNG the model reads instead. Lossy - requires a \
             vision-capable model; tune via PixelPress.* in appsettings.json.",
            role_names(&options.roles),
            options.min_characters
        )
    }

    fn is_enabled(&self) -> bool {
        self.options.read().pixel_press.enabled
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let options = self.options.read().pixel_press.clone();
        if options.enabled {
            match render_messages(context, &options) {
                Ok((0, _)) => {}
                Ok((count, characters)) => {
                    log::info!(
                        "PixelPress: rendered {count} text block(s) ({characters} chars) to PNG before upstream."
                    );
                }
                Err(error) => log::warn!("PixelPress: sending the text as it is because rendering failed: {error}"),
            }
        }
        next.run(context).await
    }
}

/// Returns the number of rendered texts and their characters.
fn render_messages(context: &mut ChatContext, options: &PixelPressOptions) -> Result<(usize, usize), ProxyError> {
    let is_long = |text: &str| length(text) >= options.min_characters;
    let (mut count, mut characters) = (0, 0);
    let mut font = None;
    for message in context.messages_mut() {
        if !has_role(&options.roles, message.get("role").and_then(Value::as_str)) {
            continue;
        }
        let parts = match message.get("content") {
            Some(Value::String(text)) => vec![json!({ "type": "text", "text": text })],
            Some(Value::Array(parts)) => parts.clone(),
            _ => continue,
        };

        let mut rendered = Vec::with_capacity(parts.len() + 1);
        let before = count;
        for part in parts {
            match part["text"].as_str().filter(|text| part["type"] == "text" && is_long(text)) {
                Some(text) => {
                    let font = match &font {
                        Some(font) => font,
                        None => font.insert(load_font()?),
                    };
                    let url = render(text, font, options)?;
                    rendered.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                    count += 1;
                    characters += length(text);
                }
                None => rendered.push(part),
            }
        }
        if count > before {
            if options.include_hint {
                rendered.insert(0, json!({ "type": "text", "text": HINT }));
            }
            message.insert("content".into(), rendered.into());
        }
    }
    Ok((count, characters))
}

fn load_font() -> Result<FontVec, ProxyError> {
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let candidates = [
        format!(r"{windows}\Fonts\consola.ttf"),
        format!(r"{windows}\Fonts\cour.ttf"),
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf".into(),
    ];
    let mut data = candidates.iter().filter_map(|path| std::fs::read(path).ok());
    data.find_map(|data| FontVec::try_from_vec(data).ok()).ok_or_else(|| internal("no monospace font was found"))
}

fn render(text: &str, font: &FontVec, options: &PixelPressOptions) -> Result<String, ProxyError> {
    let lines = wrap(text, options.max_columns.max(1));
    // Font sizes count pixels per em, while ab_glyph counts the height of a line.
    let size = options.font_size.max(6) as f32;
    let scale = PxScale::from(size * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0));
    let scaled = font.as_scaled(scale);
    let line_height = (scaled.height() + scaled.line_gap()).ceil();
    let columns = lines.iter().map(|line| line.chars().count()).max().unwrap_or(0);

    let width = (columns as f32 * scaled.h_advance(scaled.glyph_id('M')) + 2.0 * PADDING).ceil().max(16.0) as usize;
    let height = (lines.len() as f32 * line_height + 2.0 * PADDING).max(16.0) as usize;
    let mut pixels = vec![255u8; width * height];
    for (row, line) in lines.iter().enumerate() {
        let baseline = PADDING + scaled.ascent() + row as f32 * line_height;
        let mut x = PADDING;
        for c in line.chars() {
            let id = scaled.glyph_id(c);
            if let Some(outline) = font.outline_glyph(id.with_scale_and_position(scale, point(x, baseline))) {
                let bounds = outline.px_bounds();
                outline.draw(|dx, dy, coverage| {
                    let (px, py) = (bounds.min.x as i64 + i64::from(dx), bounds.min.y as i64 + i64::from(dy));
                    if (0..width as i64).contains(&px) && (0..height as i64).contains(&py) {
                        let pixel = &mut pixels[py as usize * width + px as usize];
                        *pixel = (*pixel).min(((1.0 - coverage.clamp(0.0, 1.0)) * 255.0) as u8);
                    }
                });
            }
            x += scaled.h_advance(id);
        }
    }

    let png = encode(&pixels, width as u32, height as u32).map_err(|e| internal(e.to_string()))?;
    Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)))
}

fn encode(pixels: &[u8], width: u32, height: u32) -> Result<Vec<u8>, png::EncodingError> {
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(data)
}

fn wrap(text: &str, columns: usize) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let characters: Vec<char> = line.chars().collect();
        if characters.is_empty() {
            lines.push(String::new());
        }
        lines.extend(characters.chunks(columns).map(|chunk| chunk.iter().collect::<String>()));
    }
    lines
}
