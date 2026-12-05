use crate::actions::voice_settings::avatar::{self, AvatarStyle};
use crate::cache::{CachedGuild, channel_name_cache, guild_cache, refresh_guild_cache};
use crate::client::{current_voice_channel, discord_client};

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use discord_ipc_rust::models::send::commands::{
	GetChannelArgs, GetChannelsArgs, SelectTextChannelArgs, SelectVoiceChannelArgs, SentCommand,
};
use discord_ipc_rust::models::shared::{Channel, ChannelType};
use openaction::{
	Action, ActionUuid, Instance, InstanceId, OpenActionResult, async_trait, visible_instances,
};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

#[derive(Clone, Copy)]
enum ChannelKind {
	Text,
	Voice,
}

impl ChannelKind {
	fn matches(self, channel_type: &ChannelType) -> bool {
		match channel_type {
			ChannelType::GuildText
			| ChannelType::GuildAnnouncement
			| ChannelType::AnnouncementThread
			| ChannelType::PublicThread
			| ChannelType::PrivateThread => matches!(self, ChannelKind::Text),
			ChannelType::GuildVoice | ChannelType::GuildStageVoice => {
				matches!(self, ChannelKind::Voice)
			}
			ChannelType::DirectMessage
			| ChannelType::GroupDirectMessage
			| ChannelType::GuildCategory
			| ChannelType::GuildDirectory
			| ChannelType::GuildForum
			| ChannelType::GuildMedia
			| ChannelType::Unknown => false,
		}
	}
}

fn channel_request_map() -> &'static RwLock<HashMap<InstanceId, ChannelKind>> {
	static REQUESTS: OnceLock<RwLock<HashMap<InstanceId, ChannelKind>>> = OnceLock::new();
	REQUESTS.get_or_init(|| RwLock::new(HashMap::new()))
}

async fn get_all_instances() -> impl Iterator<Item = Arc<Instance>> {
	visible_instances(TextChannelAction::UUID)
		.await
		.into_iter()
		.chain(visible_instances(VoiceChannelAction::UUID).await)
		.chain(visible_instances(crate::actions::SoundboardAction::UUID).await)
}

pub async fn send_guilds_to_pi(instance: Option<&Instance>) {
	#[derive(Serialize)]
	struct Payload {
		guilds: Vec<CachedGuild>,
	}

	let cache = guild_cache().read().await;
	let payload = Payload {
		guilds: cache.clone(),
	};

	match instance {
		Some(inst) => {
			let _ = inst.send_to_property_inspector(&payload).await;
		}
		None => {
			for inst in get_all_instances().await {
				let _ = inst.send_to_property_inspector(&payload).await;
			}
		}
	}
}

pub async fn send_cached_guilds_to_pi(instance: &Instance) -> OpenActionResult<()> {
	if !guild_cache().read().await.is_empty() {
		send_guilds_to_pi(Some(instance)).await;
		Ok(())
	} else {
		refresh_guild_cache(instance).await
	}
}

pub async fn send_channels_to_pi(channels: &[Channel]) {
	#[derive(Serialize)]
	struct ChannelInfo {
		id: String,
		name: String,
	}
	#[derive(Serialize)]
	struct Payload {
		channels: Vec<ChannelInfo>,
	}

	let mut requests = channel_request_map().write().await;

	for instance in get_all_instances().await {
		if let Some(kind) = requests.remove(&instance.instance_id) {
			let mut filtered: Vec<_> = channels
				.iter()
				.filter(|c| kind.matches(&c.channel_type))
				.map(|c| ChannelInfo {
					id: c.id.clone(),
					name: c.name.as_deref().unwrap_or("").to_owned(),
				})
				.collect();
			filtered.sort_by_key(|x| x.name.to_lowercase());

			let _ = instance
				.send_to_property_inspector(Payload { channels: filtered })
				.await;
		}
	}
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum PiRequest {
	RequestChannels { guild_id: String },
}

impl PiRequest {
	async fn handle(
		instance: &Instance,
		payload: &serde_json::Value,
		kind: ChannelKind,
	) -> OpenActionResult<()> {
		let Ok(request) = serde_json::from_value(payload.clone()) else {
			return Ok(());
		};

		match request {
			PiRequest::RequestChannels { guild_id } => {
				channel_request_map()
					.write()
					.await
					.insert(instance.instance_id.clone(), kind);

				let mut client_lock = discord_client().write().await;
				if let Some(client) = client_lock.as_mut()
					&& let Err(e) = client
						.emit_command(&SentCommand::GetChannels(GetChannelsArgs { guild_id }))
						.await
				{
					log::error!("Failed to request channels: {}", e);
				}
			}
		}

		Ok(())
	}
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct ChannelActionSettings {
	pub guild_id: String,
	pub channel_id: String,
	pub icon_style: AvatarStyle,
	pub show_name: bool,
}

impl Default for ChannelActionSettings {
	fn default() -> Self {
		Self {
			guild_id: String::new(),
			channel_id: String::new(),
			icon_style: AvatarStyle::default(),
			show_name: true,
		}
	}
}

// ---------------------------------------------------------------------------
// Server icon + channel name on the key
// ---------------------------------------------------------------------------

fn pending_channel_lookups() -> &'static RwLock<std::collections::HashSet<String>> {
	static PENDING: OnceLock<RwLock<std::collections::HashSet<String>>> = OnceLock::new();
	PENDING.get_or_init(Default::default)
}

pub async fn remember_channel_names(channels: &[Channel]) {
	let mut cache = channel_name_cache().write().await;
	let mut pending = pending_channel_lookups().write().await;
	for channel in channels {
		pending.remove(&channel.id);
		if let Some(name) = &channel.name {
			cache.insert(channel.id.clone(), name.clone());
		}
	}
}

/// Asks every visible text/voice channel key to redraw (via didReceiveSettings).
pub async fn refresh_channel_keys() {
	for instance in visible_instances(TextChannelAction::UUID)
		.await
		.into_iter()
		.chain(visible_instances(VoiceChannelAction::UUID).await)
	{
		let _ = instance.get_settings().await;
	}
}

async fn lookup_channel_name(channel_id: &str) -> Option<String> {
	if let Some(name) = channel_name_cache().read().await.get(channel_id) {
		return Some(name.clone());
	}
	if !pending_channel_lookups()
		.write()
		.await
		.insert(channel_id.to_owned())
	{
		return None; // already asked
	}
	let mut client_lock = discord_client().write().await;
	if let Some(client) = client_lock.as_mut()
		&& let Err(e) = client
			.emit_command(&SentCommand::GetChannel(GetChannelArgs {
				channel_id: channel_id.to_owned(),
			}))
			.await
	{
		log::error!("Failed to request channel {}: {}", channel_id, e);
	}
	if client_lock.is_none() {
		// Not connected yet; try again on the next refresh.
		pending_channel_lookups().write().await.remove(channel_id);
	}
	None
}

/// Turns Discord's icon URL into a PNG URL at a size suited to keys.
fn png_icon_url(url: &str) -> String {
	let base = url.split('?').next().unwrap_or(url);
	let base = match base.rsplit_once('.') {
		Some((stem, ext)) if ext.len() <= 4 && !stem.ends_with('/') => stem,
		_ => base,
	};
	format!("{base}.png?size=256")
}

/// Splits a channel name over lines so it fits on a key.
fn wrap_title(name: &str, max: usize) -> String {
	let mut lines: Vec<String> = Vec::new();
	let mut line = String::new();
	// Break after separators so "music-requests" becomes "music-" / "requests".
	let mut word = String::new();
	let mut words = Vec::new();
	for ch in name.chars() {
		word.push(ch);
		if matches!(ch, '-' | '_' | ' ') {
			words.push(std::mem::take(&mut word));
		}
	}
	if !word.is_empty() {
		words.push(word);
	}
	for w in words {
		if !line.is_empty() && line.chars().count() + w.trim_end().chars().count() > max {
			lines.push(std::mem::take(&mut line).trim_end().to_owned());
		}
		line.push_str(&w);
	}
	if !line.trim().is_empty() {
		lines.push(line.trim_end().to_owned());
	}
	lines.join("\n")
}

async fn update_channel_key(
	instance: &Instance,
	settings: &ChannelActionSettings,
	kind: ChannelKind,
	force: bool,
) {
	// Title: the channel name.
	let title = if settings.show_name && !settings.channel_id.is_empty() {
		lookup_channel_name(&settings.channel_id)
			.await
			.map(|name| match kind {
				ChannelKind::Text => wrap_title(&format!("#{name}"), 9),
				ChannelKind::Voice => wrap_title(&name, 9),
			})
	} else {
		None
	};

	// Image: the server icon.
	let icon = if settings.icon_style == AvatarStyle::Off || settings.guild_id.is_empty() {
		None
	} else {
		let live = guild_cache()
			.read()
			.await
			.iter()
			.find(|g| g.id == settings.guild_id)
			.and_then(|g| g.icon_url.clone())
			.map(|url| (url.clone(), png_icon_url(&url)));
		avatar::cached_image(&format!("guild-{}", settings.guild_id), live).await
	};

	let signature = format!(
		"{:?}|{:?}|{:?}",
		title,
		icon.as_ref().map(|(key, _)| key),
		settings.icon_style
	);
	let instance_key = instance.instance_id.to_string();
	if !force && avatar::last_sent().read().await.get(&instance_key) == Some(&signature) {
		return;
	}

	let _ = instance.set_title(title.clone(), None).await;

	match icon {
		Some((_, bytes)) => {
			let style = settings.icon_style;
			let voice = matches!(kind, ChannelKind::Voice);
			let rendered = tokio::task::spawn_blocking(move || {
				let normal =
					avatar::render(&bytes, style, None, false).map(|p| avatar::to_data_url(&p));
				let active = if voice {
					avatar::render(&bytes, style, None, true).map(|p| avatar::to_data_url(&p))
				} else {
					None
				};
				(normal, active)
			})
			.await
			.unwrap_or((None, None));

			match (kind, rendered) {
				(ChannelKind::Voice, (Some(normal), Some(active))) => {
					let _ = instance.set_image(Some(normal), Some(0)).await;
					let _ = instance.set_image(Some(active), Some(1)).await;
				}
				(_, (Some(normal), _)) => {
					let _ = instance.set_image(Some(normal), None).await;
				}
				_ => clear_image(instance, kind).await,
			}
		}
		None => clear_image(instance, kind).await,
	}

	avatar::last_sent()
		.write()
		.await
		.insert(instance_key, signature);
}

async fn clear_image(instance: &Instance, kind: ChannelKind) {
	match kind {
		ChannelKind::Voice => {
			let _ = instance.set_image(None::<String>, Some(0)).await;
			let _ = instance.set_image(None::<String>, Some(1)).await;
		}
		ChannelKind::Text => {
			let _ = instance.set_image(None::<String>, None).await;
		}
	}
}

pub struct TextChannelAction;
#[async_trait]
impl Action for TextChannelAction {
	const UUID: ActionUuid = "me.amankhanna.oadiscord.textchannel";
	type Settings = ChannelActionSettings;

	async fn will_appear(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		update_channel_key(instance, settings, ChannelKind::Text, true).await;
		Ok(())
	}

	async fn did_receive_settings(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		update_channel_key(instance, settings, ChannelKind::Text, false).await;
		Ok(())
	}

	async fn property_inspector_did_appear(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		send_cached_guilds_to_pi(instance).await
	}

	async fn send_to_plugin(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
		payload: &serde_json::Value,
	) -> OpenActionResult<()> {
		PiRequest::handle(instance, payload, ChannelKind::Text).await
	}

	async fn key_up(&self, instance: &Instance, settings: &Self::Settings) -> OpenActionResult<()> {
		if settings.channel_id.is_empty() {
			instance.show_alert().await?;
			return Ok(());
		}

		let mut client_lock = discord_client().write().await;
		let Some(client) = client_lock.as_mut() else {
			log::error!("Discord client not initialized");
			instance.show_alert().await?;
			return Ok(());
		};

		if let Err(e) = client
			.emit_command(&SentCommand::SelectTextChannel(SelectTextChannelArgs {
				channel_id: Some(settings.channel_id.clone()),
				timeout: None,
			}))
			.await
		{
			log::error!("Failed to select text channel: {}", e);
			instance.show_alert().await?;
		}

		Ok(())
	}
}

async fn sync_voice_channel_state(
	instance: &Instance,
	settings: &ChannelActionSettings,
) -> OpenActionResult<()> {
	let is_active = current_voice_channel()
		.read()
		.await
		.as_deref()
		.is_some_and(|ch| settings.channel_id == ch);

	instance.set_state(if is_active { 1 } else { 0 }).await
}

pub struct VoiceChannelAction;
#[async_trait]
impl Action for VoiceChannelAction {
	const UUID: ActionUuid = "me.amankhanna.oadiscord.voicechannel";
	type Settings = ChannelActionSettings;

	async fn will_appear(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		update_channel_key(instance, settings, ChannelKind::Voice, true).await;
		sync_voice_channel_state(instance, settings).await
	}

	async fn did_receive_settings(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		update_channel_key(instance, settings, ChannelKind::Voice, false).await;
		sync_voice_channel_state(instance, settings).await
	}

	async fn property_inspector_did_appear(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		send_cached_guilds_to_pi(instance).await
	}

	async fn send_to_plugin(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
		payload: &serde_json::Value,
	) -> OpenActionResult<()> {
		PiRequest::handle(instance, payload, ChannelKind::Voice).await
	}

	async fn key_up(&self, instance: &Instance, settings: &Self::Settings) -> OpenActionResult<()> {
		if settings.channel_id.is_empty() {
			instance.show_alert().await?;
			return Ok(());
		}

		let mut client_lock = discord_client().write().await;
		let Some(client) = client_lock.as_mut() else {
			log::error!("Discord client not initialized");
			instance.show_alert().await?;
			return Ok(());
		};

		let current = current_voice_channel().read().await;
		let target = if current.as_deref() != Some(settings.channel_id.as_str()) {
			Some(settings.channel_id.clone())
		} else {
			None
		};
		drop(current);

		if let Err(e) = client
			.emit_command(&SentCommand::SelectVoiceChannel(SelectVoiceChannelArgs {
				channel_id: target,
				force: Some(true),
				navigate: Some(false),
				timeout: None,
			}))
			.await
		{
			log::error!("Failed to select or deselect voice channel: {}", e);
			instance.show_alert().await?;
		}

		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn channel_list_with_unknown_type_parses() {
		use discord_ipc_rust::models::receive::commands::ReturnedCommand;
		let cmd: ReturnedCommand = serde_json::from_str(
			r#"{"cmd":"GET_CHANNELS","data":{"channels":[{"id":"1","name":"general","type":0},{"id":"2","name":"new","type":20}]}}"#,
		)
		.unwrap();
		let ReturnedCommand::GetChannels { channels } = cmd else {
			panic!()
		};
		assert!(ChannelKind::Text.matches(&channels[0].channel_type));
		assert!(!ChannelKind::Text.matches(&channels[1].channel_type));
	}

	#[test]
	fn wraps_and_urls() {
		assert_eq!(wrap_title("#general", 9), "#general");
		assert_eq!(wrap_title("#music-requests", 9), "#music-\nrequests");
		assert_eq!(wrap_title("Gaming Lounge 2", 9), "Gaming\nLounge 2");
		assert_eq!(
			png_icon_url("https://cdn.discordapp.com/icons/1/abc.webp?size=128"),
			"https://cdn.discordapp.com/icons/1/abc.png?size=256"
		);
		assert_eq!(
			png_icon_url("https://cdn.discordapp.com/icons/1/abc"),
			"https://cdn.discordapp.com/icons/1/abc.png?size=256"
		);
	}
}
