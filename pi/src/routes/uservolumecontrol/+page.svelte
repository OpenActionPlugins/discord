<script lang="ts">
	import {
		actionSettings,
		actionInfo,
		eventTarget,
	} from "@openaction/svelte-pi";

	import ApplicationSettings from "$lib/ApplicationSettings.svelte";

	type UserVolumeControlActionType = "Increase" | "Decrease" | "Set" | "Mute";
	type AvatarStyle = "Full" | "Circle" | "Off";

	interface User {
		id: string;
		nick: string;
	}

	const MIN_STEP_SIZE = 1;
	const MAX_STEP_SIZE = 100;
	const MIN_SET_VOLUME = 0;
	const MAX_SET_VOLUME = 200;
	const DEFAULT_STEP_SIZE = 5;
	const DEFAULT_SET_VOLUME = 100;
	const DEFAULT_ACTION_TYPE: UserVolumeControlActionType = "Increase";

	let users: User[] = $state([]);

	let selectedUser = $derived($actionSettings.user_id ?? "");
	let selectedActionType: UserVolumeControlActionType = $derived(
		$actionSettings.action_type ?? DEFAULT_ACTION_TYPE,
	);
	let isSetVolume = $derived(selectedActionType === "Set");
	let isMute = $derived(selectedActionType === "Mute");

	let currentStepSize = $derived(
		$actionSettings.step_size ?? DEFAULT_STEP_SIZE,
	);
	let avatarStyle: AvatarStyle = $derived(
		$actionSettings.avatar_style ?? "Full",
	);
	let showBadge: boolean = $derived($actionSettings.show_badge ?? false);

	let currentSetVolume = $derived(
		$actionSettings.set_volume ?? DEFAULT_SET_VOLUME,
	);

	eventTarget.addEventListener("sendToPropertyInspector", (event: any) => {
		const payload = event.detail?.payload ?? {};

		if (Array.isArray(payload.users)) {
			users = payload.users;
			// Only pick a default when nothing is selected yet: the list can be partial (e.g.
			// voice states still arriving) or not include the saved user right now (they left
			// the call), and that must not overwrite the user's choice.
			if (!selectedUser && users.length > 0) {
				$actionSettings = { ...$actionSettings, user_id: users[0].id };
			}
		}
	});

	function updateUser(event: Event) {
		const user_id = (event.target as HTMLSelectElement).value;
		$actionSettings = { ...$actionSettings, user_id };
	}

	function updateActionType(event: Event) {
		const action_type = (event.target as HTMLSelectElement)
			.value as UserVolumeControlActionType;
		$actionSettings = { ...$actionSettings, action_type };
	}

	function updateStepSize(event: Event) {
		const step_size = parseInt((event.target as HTMLInputElement).value);
		$actionSettings = { ...$actionSettings, step_size };
	}

	function updateAvatarStyle(event: Event) {
		const avatar_style = (event.target as HTMLSelectElement)
			.value as AvatarStyle;
		$actionSettings = { ...$actionSettings, avatar_style };
	}

	function updateShowBadge(event: Event) {
		const show_badge = (event.target as HTMLInputElement).checked;
		$actionSettings = { ...$actionSettings, show_badge };
	}

	function updateSetVolume(event: Event) {
		const set_volume = parseInt((event.target as HTMLInputElement).value);
		$actionSettings = { ...$actionSettings, set_volume };
	}
</script>

<div class="space-y-4 text-neutral-200">
	<div class="grid grid-cols-[250px_1fr] items-center">
		<label for="user" class="text-sm">Target</label>
		<div class="select-wrapper">
			<select
				id="user"
				value={selectedUser}
				onchange={updateUser}
				class="w-full"
			>
				{#if users.length === 0 && !selectedUser}
					<option value="" disabled>No users found</option>
				{:else}
					{#if selectedUser && !users.some((u) => u.id === selectedUser)}
						<option value={selectedUser}>User not in this call</option>
					{/if}
					{#each users as user}
						<option value={user.id}>{user.nick}</option>
					{/each}
				{/if}
			</select>
		</div>
	</div>

	{#if $actionInfo?.payload.controller !== "Encoder"}
		<div class="grid grid-cols-[250px_1fr] items-center">
			<label for="actionType" class="text-sm">Action</label>
			<div class="select-wrapper">
				<select
					id="actionType"
					value={selectedActionType}
					onchange={updateActionType}
					class="w-full"
				>
					<option value="Increase">Increase</option>
					<option value="Decrease">Decrease</option>
					<option value="Set">Set</option>
					<option value="Mute">Mute</option>
				</select>
			</div>
		</div>
	{/if}

	{#if isSetVolume}
		<div class="grid grid-cols-[250px_1fr] items-center">
			<label for="setVolume" class="text-sm">Volume Level</label>
			<div class="flex flex-row items-center space-x-4">
				<input
					id="setVolume"
					type="range"
					min={MIN_SET_VOLUME}
					max={MAX_SET_VOLUME}
					value={currentSetVolume}
					oninput={updateSetVolume}
					class="h-1.5 w-full cursor-pointer"
				/>
				<span>{currentSetVolume}%</span>
			</div>
		</div>
	{:else if !isMute}
		<div class="grid grid-cols-[250px_1fr] items-center">
			<label for="stepSize" class="text-sm">Volume Step Size</label>
			<div class="flex flex-row items-center space-x-4">
				<input
					id="stepSize"
					type="range"
					min={MIN_STEP_SIZE}
					max={MAX_STEP_SIZE}
					value={currentStepSize}
					oninput={updateStepSize}
					class="h-1.5 w-full cursor-pointer"
				/>
				<span>{currentStepSize}%</span>
			</div>
		</div>
	{/if}

	<div class="grid grid-cols-[250px_1fr] items-center">
		<label for="avatarStyle" class="text-sm">Avatar Style</label>
		<div class="select-wrapper">
			<select
				id="avatarStyle"
				value={avatarStyle}
				onchange={updateAvatarStyle}
				class="w-full"
			>
				<option value="Full">Full button</option>
				<option value="Circle">Circle</option>
				<option value="Off">Off (default icon)</option>
			</select>
		</div>
	</div>

	{#if avatarStyle !== "Off" && $actionInfo?.payload.controller !== "Encoder"}
		<div class="grid grid-cols-[250px_1fr] items-center">
			<label for="showBadge" class="text-sm">Show Action Badge</label>
			<input
				id="showBadge"
				type="checkbox"
				checked={showBadge}
				onchange={updateShowBadge}
				class="h-4 w-4 cursor-pointer justify-self-start"
			/>
		</div>
	{/if}
</div>

<hr class="my-4 border-neutral-700" />

<ApplicationSettings />
