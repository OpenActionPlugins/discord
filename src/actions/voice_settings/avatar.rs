// Shows the selected user's Discord profile picture as the key image.
//
// Avatars are fetched from Discord's CDN while the user is in the current voice
// channel, then cached in memory and on disk so the key keeps showing the picture
// after the user leaves or the plugin restarts. The picture can be drawn full-bleed
// or as a circle, optionally with a badge showing the key's action (+, -, =, x).

use super::audio_device_utils::user_voice_settings_map;
use super::user_volume_control::{UserVolumeControlActionType, UserVolumeControlSettings};

use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use image::{ImageFormat, Rgba, RgbaImage, imageops::FilterType};
use openaction::Instance;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// How a picture (user avatar or server icon) is drawn on a key.
#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq, Debug)]
pub enum AvatarStyle {
	#[default]
	Full,
	Circle,
	Off,
}

type AvatarBytes = Arc<Vec<u8>>;

/// cache id -> (version key, PNG bytes)
fn memory_cache() -> &'static RwLock<HashMap<String, (String, AvatarBytes)>> {
	static CACHE: OnceLock<RwLock<HashMap<String, (String, AvatarBytes)>>> = OnceLock::new();
	CACHE.get_or_init(Default::default)
}

/// instance id -> what was last sent to it, to avoid resending identical images
pub(crate) fn last_sent() -> &'static RwLock<HashMap<String, String>> {
	static SENT: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
	SENT.get_or_init(Default::default)
}

fn cache_dir() -> Option<PathBuf> {
	let base = std::env::var_os("XDG_CACHE_HOME")
		.map(PathBuf::from)
		.filter(|p| p.is_absolute())
		.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
	Some(base.join("oadiscord").join("avatars"))
}

fn avatar_url(user_id: &str, hash: Option<&str>) -> String {
	match hash {
		Some(hash) => format!("https://cdn.discordapp.com/avatars/{user_id}/{hash}.png?size=256"),
		None => {
			let index = user_id.parse::<u64>().map(|id| (id >> 22) % 6).unwrap_or(0);
			format!("https://cdn.discordapp.com/embed/avatars/{index}.png")
		}
	}
}

async fn read_disk(user_id: &str) -> Option<(String, AvatarBytes)> {
	let dir = cache_dir()?;
	let key = tokio::fs::read_to_string(dir.join(format!("{user_id}.key")))
		.await
		.ok()?;
	let bytes = tokio::fs::read(dir.join(format!("{user_id}.png")))
		.await
		.ok()?;
	Some((key.trim().to_owned(), Arc::new(bytes)))
}

async fn write_disk(user_id: &str, key: &str, bytes: &[u8]) {
	let Some(dir) = cache_dir() else { return };
	if let Err(e) = tokio::fs::create_dir_all(&dir).await {
		log::warn!("Failed to create avatar cache dir: {}", e);
		return;
	}
	let _ = tokio::fs::write(dir.join(format!("{user_id}.png")), bytes).await;
	let _ = tokio::fs::write(dir.join(format!("{user_id}.key")), key).await;
}

async fn download(url: &str) -> Option<Vec<u8>> {
	let client = reqwest::Client::builder()
		.timeout(Duration::from_secs(10))
		.build()
		.ok()?;
	let response = client.get(url).send().await.ok()?;
	if !response.status().is_success() {
		log::warn!("Avatar download failed with status {}", response.status());
		return None;
	}
	response.bytes().await.ok().map(|b| b.to_vec())
}

/// Returns (version key, PNG bytes) for a cached picture.
/// `live` is Some((key, url)) when the current version is known; the image is
/// downloaded if the cached copy is older. With `live` = None the last cached
/// copy (if any) is returned.
pub(crate) async fn cached_image(
	cache_id: &str,
	live: Option<(String, String)>,
) -> Option<(String, AvatarBytes)> {
	let cached = match memory_cache().read().await.get(cache_id).cloned() {
		Some(c) => Some(c),
		None => read_disk(cache_id).await,
	};

	let Some((key, url)) = live else {
		return cached;
	};

	if let Some(cached) = &cached
		&& cached.0 == key
	{
		memory_cache()
			.write()
			.await
			.insert(cache_id.to_owned(), cached.clone());
		return Some(cached.clone());
	}

	match download(&url).await {
		Some(bytes) => {
			write_disk(cache_id, &key, &bytes).await;
			let entry = (key, Arc::new(bytes));
			memory_cache()
				.write()
				.await
				.insert(cache_id.to_owned(), entry.clone());
			Some(entry)
		}
		None => cached,
	}
}

/// Returns (avatar key, PNG bytes) for a user, using the freshest source available.
async fn avatar_for(user_id: &str) -> Option<(String, AvatarBytes)> {
	// Some(hash) when the user is in the current voice channel.
	let live: Option<Option<String>> = user_voice_settings_map()
		.read()
		.await
		.get(user_id)
		.map(|s| s.avatar.clone());

	let live = live.map(|hash| {
		let key = hash
			.as_ref()
			.map(|h| format!("{h}@256"))
			.unwrap_or_else(|| "default".to_owned());
		(key, avatar_url(user_id, hash.as_deref()))
	});

	cached_image(user_id, live).await
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

const SIZE: u32 = 144;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Badge {
	Plus,
	Minus,
	Equals,
	Cross,
}

impl Badge {
	fn from_action(action: UserVolumeControlActionType) -> Self {
		match action {
			UserVolumeControlActionType::Increase => Badge::Plus,
			UserVolumeControlActionType::Decrease => Badge::Minus,
			UserVolumeControlActionType::Set => Badge::Equals,
			UserVolumeControlActionType::Mute => Badge::Cross,
		}
	}

	fn colour(self) -> [u8; 3] {
		match self {
			Badge::Plus => [0x23, 0xa5, 0x5a],   // Discord green
			Badge::Minus => [0xf2, 0x3f, 0x43],  // Discord red
			Badge::Equals => [0x58, 0x65, 0xf2], // Discord blurple
			Badge::Cross => [0x4e, 0x50, 0x58],  // Discord grey
		}
	}
}

/// Coverage (0..1) of a pixel by a shape given its signed distance (negative = inside).
fn coverage(signed_distance: f32) -> f32 {
	(0.5 - signed_distance).clamp(0.0, 1.0)
}

fn distance_to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
	let (pax, pay) = (p.0 - a.0, p.1 - a.1);
	let (bax, bay) = (b.0 - a.0, b.1 - a.1);
	let t = ((pax * bax + pay * bay) / (bax * bax + bay * bay)).clamp(0.0, 1.0);
	((pax - bax * t).powi(2) + (pay - bay * t).powi(2)).sqrt()
}

/// Alpha-blends `colour` over a pixel with the given coverage.
fn blend(px: &mut Rgba<u8>, colour: [u8; 3], cov: f32) {
	if cov <= 0.0 {
		return;
	}
	let src_a = cov;
	let dst_a = px[3] as f32 / 255.0;
	let out_a = src_a + dst_a * (1.0 - src_a);
	for i in 0..3 {
		let src = colour[i] as f32;
		let dst = px[i] as f32;
		px[i] = ((src * src_a + dst * dst_a * (1.0 - src_a)) / out_a).round() as u8;
	}
	px[3] = (out_a * 255.0).round() as u8;
}

/// Scales a pixel's alpha down to `keep` (used to cut shapes out of the avatar).
fn mask(px: &mut Rgba<u8>, keep: f32) {
	px[3] = (px[3] as f32 * keep.clamp(0.0, 1.0)).round() as u8;
}

pub fn render(
	avatar_png: &[u8],
	style: AvatarStyle,
	badge: Option<Badge>,
	ring: bool,
) -> Option<Vec<u8>> {
	let avatar = image::load_from_memory(avatar_png).ok()?.to_rgba8();
	let s = SIZE as f32;

	let mut img = RgbaImage::new(SIZE, SIZE);
	let circle = style == AvatarStyle::Circle;

	// Avatar placement.
	let (avatar_size, avatar_offset) = if circle {
		let d = (s * 0.84).round() as u32;
		(d, (SIZE - d) / 2)
	} else {
		(SIZE, 0)
	};
	let scaled = image::imageops::resize(&avatar, avatar_size, avatar_size, FilterType::Lanczos3);
	image::imageops::overlay(
		&mut img,
		&scaled,
		avatar_offset as i64,
		avatar_offset as i64,
	);

	let centre = s / 2.0;
	let avatar_radius = avatar_size as f32 / 2.0;

	if circle {
		for (x, y, px) in img.enumerate_pixels_mut() {
			let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
			let d = ((fx - centre).powi(2) + (fy - centre).powi(2)).sqrt();
			mask(px, coverage(d - avatar_radius));
		}
	}

	if ring {
		// Green "connected" ring, like Discord's speaking indicator.
		let colour = [0x23, 0xa5, 0x5a];
		for (x, y, px) in img.enumerate_pixels_mut() {
			let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
			let d = if circle {
				let r = ((fx - centre).powi(2) + (fy - centre).powi(2)).sqrt();
				// Band from radius+3 to radius+8.
				(r - (avatar_radius + 5.5)).abs() - 2.5
			} else {
				// Inner border 7px thick.
				let edge = fx.min(fy).min(s - fx).min(s - fy);
				edge - 7.0
			};
			blend(px, colour, coverage(d));
		}
	}

	if let Some(badge) = badge {
		// Like Discord's status dot: on the circle's edge at 45°, or in the corner.
		let badge_radius = s * 0.19;
		let (bx, by) = if circle {
			let off = avatar_radius * std::f32::consts::FRAC_1_SQRT_2;
			(centre + off, centre + off)
		} else {
			(s - badge_radius - s * 0.04, s - badge_radius - s * 0.04)
		};
		let ring = s * 0.045;
		let colour = badge.colour();
		let glyph_half_len = badge_radius * 0.5;
		let stroke = badge_radius * 0.14;

		let segments: Vec<((f32, f32), (f32, f32))> = match badge {
			Badge::Plus => vec![
				((bx - glyph_half_len, by), (bx + glyph_half_len, by)),
				((bx, by - glyph_half_len), (bx, by + glyph_half_len)),
			],
			Badge::Minus => vec![((bx - glyph_half_len, by), (bx + glyph_half_len, by))],
			Badge::Equals => {
				let gap = badge_radius * 0.24;
				vec![
					(
						(bx - glyph_half_len, by - gap),
						(bx + glyph_half_len, by - gap),
					),
					(
						(bx - glyph_half_len, by + gap),
						(bx + glyph_half_len, by + gap),
					),
				]
			}
			Badge::Cross => {
				let k = glyph_half_len * std::f32::consts::FRAC_1_SQRT_2;
				vec![
					((bx - k, by - k), (bx + k, by + k)),
					((bx - k, by + k), (bx + k, by - k)),
				]
			}
		};

		for (x, y, px) in img.enumerate_pixels_mut() {
			let p = (x as f32 + 0.5, y as f32 + 0.5);
			let d = ((p.0 - bx).powi(2) + (p.1 - by).powi(2)).sqrt();

			if circle {
				// Transparent cutout ring around the badge.
				mask(px, 1.0 - coverage(d - (badge_radius + ring)));
			} else {
				// Dark outline so the badge stands out on any avatar.
				blend(
					px,
					[0x11, 0x12, 0x14],
					coverage(d - (badge_radius + ring * 0.6)),
				);
			}
			blend(px, colour, coverage(d - badge_radius));

			let glyph = segments
				.iter()
				.map(|&(a, b)| distance_to_segment(p, a, b) - stroke)
				.fold(f32::MAX, f32::min);
			blend(px, [0xff, 0xff, 0xff], coverage(glyph));
		}
	}

	let mut out = Vec::new();
	img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
		.ok()?;
	Some(out)
}

pub(crate) fn to_data_url(bytes: &[u8]) -> String {
	format!(
		"data:image/png;base64,{}",
		base64::engine::general_purpose::STANDARD.encode(bytes)
	)
}

/// Sets the key image to the user's avatar (or the default icon when there is none).
/// `force` resends even if the same image was already sent, e.g. when a key reappears.
pub async fn update_avatar(instance: &Instance, settings: &UserVolumeControlSettings, force: bool) {
	let user_id = settings.user_id.as_deref().filter(|id| !id.is_empty());
	let badge = (settings.show_badge && instance.controller != "Encoder")
		.then(|| Badge::from_action(settings.action_type));

	let avatar = match (settings.avatar_style, user_id) {
		(AvatarStyle::Off, _) | (_, None) => None,
		(_, Some(user_id)) => avatar_for(user_id).await.map(|a| (user_id, a)),
	};

	let (signature, image) = match avatar {
		Some((user_id, (key, bytes))) => {
			let signature = format!("{user_id}:{key}:{:?}:{:?}", settings.avatar_style, badge);
			let style = settings.avatar_style;
			let rendered = tokio::task::spawn_blocking(move || {
				render(&bytes, style, badge, false).map(|png| to_data_url(&png))
			})
			.await
			.ok()
			.flatten();
			match rendered {
				Some(url) => (signature, Some(url)),
				None => ("none".to_owned(), None),
			}
		}
		None => ("none".to_owned(), None),
	};

	let instance_key = instance.instance_id.to_string();
	if !force && last_sent().read().await.get(&instance_key) == Some(&signature) {
		return;
	}

	if let Err(e) = instance.set_image(image, None).await {
		log::error!("Failed to set user avatar image: {}", e);
		return;
	}
	last_sent().write().await.insert(instance_key, signature);
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Writes sample renders to $AVATAR_PREVIEW_DIR for eyeballing.
	#[test]
	fn render_previews() {
		let Some(dir) = std::env::var_os("AVATAR_PREVIEW_DIR") else {
			return;
		};
		let dir = PathBuf::from(dir);
		let src = std::env::var_os("AVATAR_PREVIEW_SRC").expect("AVATAR_PREVIEW_SRC");
		let png = std::fs::read(src).unwrap();
		for style in [AvatarStyle::Full, AvatarStyle::Circle] {
			for badge in [
				None,
				Some(Badge::Plus),
				Some(Badge::Minus),
				Some(Badge::Equals),
				Some(Badge::Cross),
			] {
				let out = render(&png, style, badge, false).unwrap();
				std::fs::write(dir.join(format!("{style:?}-{badge:?}.png")), out).unwrap();
			}
			let out = render(&png, style, None, true).unwrap();
			std::fs::write(dir.join(format!("{style:?}-ring.png")), out).unwrap();
		}
	}
}
