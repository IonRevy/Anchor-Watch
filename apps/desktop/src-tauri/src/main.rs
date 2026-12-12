//! Anchor Watch desktop app: one window with friends, groups, chat, voice and the Studio.
//!
//! The Rust core (capture, encoding, transport, cache) lives in the workspace crates;
//! this crate wires it to the Svelte front end through Tauri commands and channels.

// Release builds are a windowed app with no console. Debug builds keep the console for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clips;
mod crash;
mod awake;
mod thumbbar;
mod notice;
mod update;
mod cleanup;
mod debuglog;
mod dht;
mod dropped;
mod external;
mod automation;
mod folders;
mod clipboard;
mod game;
mod gamepages;
mod games;
mod host;
mod llm;
mod pictures;
mod pipeline;
mod playback;
mod plugins;
mod popout;
mod presets;
mod program;
mod reset;
mod settings;
mod scene;
mod scenes_kept;
mod screenpick;
mod secrets;
mod services;
mod shareaudio;
mod social;
mod camera_controls;
mod sounds;
mod stickers;
mod studio;
mod studio_audio;
mod themes;
mod clip_convert;
mod direct;
mod gpu_preference;
mod hevc;
mod plugin_exchange;
mod tracks;
mod transition;
mod overlay;
mod tunnel;
mod webwidgets;
mod watch;

#[cfg(test)]
mod fuzz_tests;

use tauri::Manager;

use settings::Settings;

/// The front end calls this once it has loaded.
#[tauri::command]
fn ui_ready() {
    println!("UI ready");
    // A page that starts (or starts again) is in no call: the mute it may have left on
    // the stream's microphone tracks goes with it.
    pipeline::audio::set_mic_muted(false, false);
}

/// Links the app may open in the browser (the About tab's).
const LINKS: &[&str] = &["https://lucide.dev/", update::RELEASES];

/// A development switch from the environment (`AW_...`), if it is to be honoured: in a
/// debug build only. A release build ignores them, so no launcher or other program can
/// quietly change its identity, where its settings live, its rendezvous server or where
/// its clips go.
pub(crate) fn dev_var(name: &str) -> Option<std::ffi::OsString> {
    if cfg!(debug_assertions) {
        std::env::var_os(name)
    } else {
        None
    }
}

/// `dev_var` as text, for switches that hold a value rather than being set or not.
pub(crate) fn dev_var_str(name: &str) -> Option<String> {
    dev_var(name).and_then(|v| v.into_string().ok())
}

/// Opens one of the app's own links in the default browser.
#[tauri::command]
fn open_link(url: String) -> Result<(), String> {
    if !LINKS.contains(&url.as_str()) {
        return Err("That is not a link the app opens.".into());
    }
    std::process::Command::new("explorer.exe")
        .arg(&url)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Could not open the browser: {e}."))
}

fn main() {
    // A failed start says why (message box and crash.log) instead of vanishing.
    {
        crash::install();
        // One copy at a time, unless debug mode is on: before the log or anything else of
        // the open copy's is touched.
        if social::second_copy_refused() {
            return;
        }
        // Debug mode: what the app says goes to a file from here on.
        debuglog::start();
        if !crash::check_webview2() {
            return;
        }
        folders::place_webview();
    }
    // What an update left beside the program: the version before.
    update::clear_leftovers();
    // A reset asked for by the last run: before anything of ours is open.
    reset::run_pending();
    // Settings open before any command runs: the host's state starts from them.
    let builder = tauri::Builder::default();
    // A plugin's game pages, for the frame a game is shown in (`gamepages.rs`).
    let builder = builder.register_uri_scheme_protocol("awgame", |_context, request| gamepages::response(&request));
    // A video a chat message carries, played as it comes (`social::clip_response`).
    let builder = builder.register_asynchronous_uri_scheme_protocol("clip", |context, request, responder| {
        let app = context.app_handle().clone();
        // Fetching a part from another PC takes a moment: never on the web view's thread.
        std::thread::spawn(move || responder.respond(social::clip_response(&app, &request)));
    });
    let builder = builder.setup(|app| {
        notice::init(app.handle());
        let settings = Settings::open();
        tracks::init_share_capture(&settings);
        gpu_preference::init();
        hevc::init(&settings);
        {
            program::init(&settings);
            camera_controls::init(&settings);
            tracks::init(&settings);
            studio_audio::init(&settings);
            plugins::init(&settings);
            scene::init();
        }
        // External sources first: channels made of them start receiving at once.
        external::start(&settings);
        {
            // This profile's keys: the node's ID is theirs, so friends know it is us.
            let dir = social::profile_dir(app.handle())?;
            let identity =
                aw_social::identity::Identity::load_or_create(&dir.join("identity.bin"))?.0;
            let identity = std::sync::Arc::new(identity);
            let host =
                host::HostState::new(&settings, app.handle().clone(), identity.id().to_string())?;
            let node = host.node();
            app.manage(host);
            let dht_on = settings.get::<bool>(settings::NET_DHT).unwrap_or(true);
            let social = social::Social::start(app.handle(), node, identity, dir, dht_on);
            social.set_relay_cap(settings.get::<u32>(settings::NET_RELAY_CAP).unwrap_or(8));
            if let Some(bytes) = settings.get::<u64>(settings::NET_FILE_LIMIT) {
                social.set_send_limit(bytes);
            }
            social.set_help_friends(settings.get::<bool>(settings::NET_RELAY).unwrap_or(false));
            app.manage(social);
            app.manage(tunnel::TunnelState::default());
            let services = services::Services::start(app.handle(), &settings);
            automation::start(app.handle().clone(), services.hub.clone());
            app.manage(services);
            crash::watch(app.handle().clone());
        }
        app.manage(settings);
        // Clip files the library has no record of (after a reset, say) are taken in.
        {
            let app = app.handle().clone();
            std::thread::spawn(move || clips::adopt_strays(&app));
        }
        // After the host state and settings: the sound board gives the node its bites.
        sounds::start(app.handle());
        Ok(())
    });
    let builder = builder
        .manage(watch::WatchState::default())
        .manage(shareaudio::ShareAudioState::default())
        // Files dropped on any window may be opened by the page's commands. Tauri
        // reports a drop on the window or on its web view, depending on the version
        // and platform, so both are listened to; a file heard of twice is kept once.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
                dropped::remember(paths);
            }
            // A player that filled the screen went with its window.
            if let tauri::WindowEvent::Destroyed = event {
                awake::window_closed(window.label());
            }
        })
        .on_webview_event(|_, event| {
            if let tauri::WebviewEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
                dropped::remember(paths);
            }
        })
        .invoke_handler(tauri::generate_handler![
            ui_ready,
            open_link,
            update::check_update,
            update::install_update,
            update::restart_updated,
            plugins::plugins_list,
            plugins::check_plugins,
            plugins::set_plugin_on,
            plugins::set_plugin_settings,
            plugins::set_part_defaults,
            plugins::set_plugin_list,
            automation::studio_act_done,
            plugins::install_plugin,
            plugins::remove_plugin,
            plugins::open_plugin_link,
            plugins::open_plugin_credit,
            plugins::open_widget_link,
            plugins::open_chat_link,
            plugins::plugin_module,
            plugins::remove_refused,
            plugins::pick_dev_plugin,
            plugins::add_dev_plugin,
            plugins::reload_dev_plugin,
            plugins::remove_dev_plugin,
            plugins::plugin_widget,
            plugins::plugin_share_programs,
            plugins::plugin_link_open,
            plugins::plugin_link_write,
            plugins::plugin_link_close,
            plugins::widget_frame,
            gamepages::game_files,
            gamepages::game_file_write,
            gamepages::game_file_read,
            gamepages::game_file_remove,
            gamepages::game_file_show,
            gamepages::game_file_dropped,
            host::list_monitors,
            host::list_presets,
            host::host_profile,
            host::set_display_name,
            host::list_audio_apps,
            host::list_share_apps,
            pipeline::audio::set_mic_muted,
            host::list_inputs,
            host::add_audio_track,
            host::update_audio_track,
            host::remove_audio_track,
            host::list_windows,
            host::set_host_preset,
            host::save_custom_preset,
            host::list_encoders,
            studio::start_preview,
            studio::stop_preview,
            studio::studio_channels,
            studio::add_channel,
            studio::remove_channel,
            studio::set_channel_source,
            studio::set_channel_available,
            studio::studio_thumbnail,
            studio::source_thumbnail,
            program::studio_settings,
            program::set_studio_settings,
            program::studio_preview,
            program::set_studio_preview,
            program::program_state,
            program::set_program_channel,
            program::program_begin,
            program::program_end,
            program::start_recording,
            program::stop_recording,
            program::studio_clip_open,
            program::studio_clip_state,
            program::studio_clip_control,
            program::studio_clip_close,
            program::studio_clip_save,
            tracks::set_track_plays,
            tracks::auto_tracks,
            tracks::set_auto_tracks,
            tracks::share_capture_choice,
            tracks::set_share_capture,
            tracks::capture_hides_border,
            clip_convert::clip_stream_open,
            clip_convert::clip_stream_seek,
            clip_convert::clip_stream_at,
            clip_convert::clip_stream_close,
            clip_convert::clip_thumbnail,
            direct::place_direct_view,
            direct::direct_view_size,
            hevc::share_hevc,
            hevc::set_share_hevc,
            hevc::hevc_notice,
            plugin_exchange::plugin_offer,
            plugin_exchange::get_plugin,
            gpu_preference::gpu_preference,
            gpu_preference::set_gpu_preference,
            camera_controls::camera_controls,
            camera_controls::set_camera_control,
            camera_controls::reset_camera_controls,
            studio_audio::studio_audio_sources,
            studio_audio::add_studio_audio,
            studio_audio::update_studio_audio,
            studio_audio::move_studio_audio,
            studio_audio::remove_studio_audio,
            scenes_kept::keep_scenes,
            scenes_kept::kept_scenes,
            scenes_kept::keep_unreadable_scenes,
            scene::set_program_scene,
            scene::set_next_scene,
            scene::next_scene_snapshot,
            studio_audio::set_studio_audio_scene,
            scene::program_layers,
            scene::layer_snapshot,
            scene::save_mask,
            scene::save_table,
            transition::pick_transition_cover,
            transition::transition_cover,
            webwidgets::web_widget_show,
            webwidgets::web_widget_hide,
            webwidgets::web_widget_reload,
            webwidgets::web_widget_close,
            program::service_keys,
            program::set_service_key,
            services::services_status,
            services::service_sign_in,
            services::service_open_page,
            services::service_cancel_sign_in,
            services::service_sign_out,
            services::services_start,
            services::services_stop,
            services::send_stream_chat,
            services::set_kick_room,
            services::kick_room,
            services::stream_image,
            services::stream_totals,
            services::stream_viewers,
            services::reset_stream_totals,
            plugins::set_part_texts,
            studio::list_cameras,
            studio::look_channel,
            studio::stop_look,
            external::list_external,
            external::add_external,
            external::remove_external,
            external::add_external_key,
            host::go_live,
            host::end_live,
            host::live_status,
            host::set_internet,
            host::start_outputs,
            host::stop_output,
            host::output_status,
            host::rendezvous_server,
            host::set_rendezvous_server,
            watch::group,
            watch::channel_thumbnail,
            watch::watch_channel,
            watch::stop_watching,
            watch::focus_channel,
            watch::retarget_channel,
            watch::watched,
            screenpick::pick_screen_color,
            popout::open_pop,
            popout::close_pop,
            popout::pop_clip,
            popout::set_pop_shape,
            popout::set_pop_fullscreen,
            host::set_share_scope,
            social::social_state,
            social::invite_link,
            social::invite_code,
            social::redeem_invite,
            social::ask_friend,
            social::accept_friend,
            social::decline_friend,
            social::remove_friend,
            social::block_person,
            social::unblock_person,
            social::set_nickname,
            social::create_group,
            social::edit_group,
            social::add_to_group,
            social::leave_group,
            social::kick_from_group,
            social::set_group_order,
            social::group_log,
            social::set_presence,
            social::open_room,
            social::read_room,
            social::older_messages,
            clipboard::copy_picture,
            social::send_message,
            social::stage_chat_file,
            social::stage_chat_path,
            social::unstage_chat_file,
            social::clip_problem,
            social::poll_tally,
            social::fetch_file,
            social::pause_file,
            social::cancel_file,
            social::stop_sending,
            social::resume_file,
            social::stage_clip,
            social::file_bytes,
            social::set_saved,
            social::avatar,
            social::group_icon,
            pictures::dropped_picture,
            social::set_group_icon,
            social::set_avatar,
            social::header,
            social::set_header,
            social::rtc_send,
            social::stream_no_path,
            social::dht_enabled,
            social::set_dht_enabled,
            social::relay_status,
            social::set_help_friends,
            social::set_relay_cap,
            social::file_limit,
            social::set_file_limit,
            social::save_file_as,
            social::ice_servers,
            social::waiting_messages,
            social::revoke_invite,
            social::invites,
            llm::llm_settings,
            reset::reset_app,
            reset::reset_ready,
            debuglog::debug_mode,
            debuglog::set_debug_mode,
            debuglog::debug_log_kept,
            debuglog::show_debug_log,
            cleanup::clean_up,
            awake::keep_display_awake,
            thumbbar::set_thumb_buttons,
            thumbbar::taskbar_light,
            themes::themes,
            themes::system_fonts,
            themes::save_theme,
            themes::theme,
            themes::delete_theme,
            themes::export_theme,
            llm::set_llm_key,
            llm::set_llm_model,
            tunnel::listening_ports,
            tunnel::tunnel_offer,
            tunnel::tunnel_stop_offer,
            tunnel::tunnel_host_attach,
            tunnel::tunnel_host_detach,
            tunnel::tunnel_host_frame,
            game::game_start,
            game::game_stop,
            game::game_allow,
            game::game_status,
            game::game_order,
            overlay::game_overlay_arm,
            overlay::game_overlay_show,
            game::game_hold,
            game::game_controllers,
            game::game_input,
            tunnel::tunnel_join,
            tunnel::tunnel_join_frame,
            tunnel::tunnel_leave,
            tunnel::tunnel_status,
            sounds::sound_board,
            sounds::sound_bite,
            sounds::sound_source,
            sounds::sound_bite_icon,
            sounds::friend_bite_icon,
            sounds::friend_sounds,
            sounds::friend_bite,
            sounds::read_audio_file,
            sounds::add_sound,
            sounds::edit_sound,
            sounds::delete_sound,
            sounds::play_sound,
            sounds::set_sound_mute,
            sounds::copy_friend_sound,
            sounds::sound_copy_waits,
            shareaudio::share_audio_start,
            shareaudio::share_audio_stop,
            stickers::stickers,
            stickers::add_sticker,
            stickers::sticker,
            stickers::delete_sticker,
            watch::playback_state,
            watch::playback_control,
            clips::save_clip,
            clips::list_clips,
            clips::show_clip,
            clips::open_clips_folder,
            clips::clip_folders,
            clips::delete_clip,
        ]);

    let app = match builder.build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(e) => {
            eprintln!("Anchor Watch could not start: {e}");
            crash::fatal(&e.to_string());
            std::process::exit(1);
        }
    };
    app.run(|handle, event| {
        if let tauri::RunEvent::Exit = event {
            // Stop capture and encoding cleanly before the process goes away.
            {
                if let Some(state) = handle.try_state::<host::HostState>() {
                    state.shut_down();
                }
                if let Some(state) = handle.try_state::<watch::WatchState>() {
                    state.shut_down();
                }
                // Chats not saved are deleted from disk as the app closes.
                if let Some(social) = handle.try_state::<std::sync::Arc<social::Social>>() {
                    social.close();
                }
                crash::closed();
            }
        }
    });
}
