use super::*;

#[test]
fn unfocused_floating_window_overlay_does_not_hijack_cli_polish_shortcut() {
    use crate::window::{overlay_claims_polish, OverlayKind};
    // Floating windows (like Flash Note kept open side-by-side) only claim polish when focused.
    assert!(!overlay_claims_polish(OverlayKind::Window, false));
    assert!(overlay_claims_polish(OverlayKind::Window, true));
    assert!(!overlay_claims_polish(OverlayKind::Float, false));
    assert!(overlay_claims_polish(OverlayKind::Float, true));
    // Modal dialogs/popups (like Prompt modal) always hold keyboard focus.
    assert!(overlay_claims_polish(OverlayKind::Dialog, false));
    assert!(overlay_claims_polish(OverlayKind::Dialog, true));
}

#[test]
fn core_error_dismissal_survives_failed_retries_but_resets_after_recovery() {
    let mut dismissed = Some("connection closed".to_owned());
    let mut core = crate::update::CoreInfo { updating: true, ..Default::default() };
    crate::window::reconcile_core_update_error(&mut dismissed, &core);
    assert!(dismissed.is_some());
    core.updating = false;
    core.error = Some("connection closed".into());
    crate::window::reconcile_core_update_error(&mut dismissed, &core);
    assert_eq!(dismissed, core.error);
    core.error = None;
    crate::window::reconcile_core_update_error(&mut dismissed, &core);
    assert!(dismissed.is_none());
    core.error = Some("connection closed".into());
    crate::window::reconcile_core_update_error(&mut dismissed, &core);
    assert_ne!(dismissed, core.error);
    dismissed = core.error.clone();
    core.error = Some("checksum mismatch".into());
    crate::window::reconcile_core_update_error(&mut dismissed, &core);
    assert!(dismissed.is_none());
}

#[test]
fn going_back_into_a_split_column_takes_its_top_pane_whatever_the_fractions() {
    let r = |x: f32, y: f32, w: f32, h: f32| gpui::Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    // An odd height splits into halves a fraction apart, the bottom one larger.
    let column = || vec![("top".to_owned(), r(0.0, 0.0, 400.0, 300.4)), ("bottom".to_owned(), r(0.0, 300.4, 400.0, 300.6))];
    assert_eq!(crate::window::nearest(r(401.0, 0.0, 399.0, 601.0), "left", column(), &[]).as_deref(), Some("top"));
    // More overlap by a pixel or more still decides.
    assert_eq!(crate::window::nearest(r(401.0, 250.0, 399.0, 351.0), "left", column(), &[]).as_deref(), Some("bottom"));
    // A visited pane wins even when an unvisited pane has more overlap.
    assert_eq!(crate::window::nearest(r(401.0, 250.0, 399.0, 351.0), "left", column(), &["top".to_owned()]).as_deref(), Some("top"));
}

#[test]
fn directional_round_trips_return_to_the_recent_pane_in_either_split() {
    let r = |x: f32, y: f32, w: f32, h: f32| gpui::Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    for (a, b, other, out, back) in [
        (r(0.0, 0.0, 400.0, 300.4), r(0.0, 300.4, 400.0, 300.6), r(401.0, 0.0, 399.0, 601.0), "right", "left"),
        (r(0.0, 0.0, 300.4, 400.0), r(300.4, 0.0, 300.6, 400.0), r(0.0, 401.0, 601.0, 399.0), "down", "up"),
    ] {
        let split = || vec![("a".to_owned(), a), ("b".to_owned(), b)];
        assert_eq!(crate::window::nearest(other, back, split(), &[]).as_deref(), Some("a"));
        let mut history = Vec::new();
        for (id, bounds) in [("a", a), ("b", b), ("a", a)] {
            crate::window::remember_pane(&mut history, id);
            assert_eq!(crate::window::nearest(bounds, out, vec![("other".to_owned(), other)], &history).as_deref(), Some("other"));
            crate::window::remember_pane(&mut history, "other");
            assert_eq!(crate::window::nearest(other, back, split(), &history).as_deref(), Some(id));
            crate::window::remember_pane(&mut history, id);
        }
        assert_eq!(history.len(), 3);
        // Recency cannot select a pane outside the requested direction.
        assert_eq!(crate::window::nearest(other, out, split(), &history), None);
    }
}

#[test]
fn normalize_requested_folder_expands_home_for_local_and_remote() {
    assert_eq!(crate::window::normalize_requested_folder(None, None), None);
    assert_eq!(crate::window::normalize_requested_folder(Some("~".into()), None), Some(crate::window::home()));
    assert_eq!(crate::window::normalize_requested_folder(Some("".into()), None), Some(crate::window::home()));
    assert_eq!(crate::window::normalize_requested_folder(Some("~".into()), Some("wsl")), Some(String::new()));
    assert_eq!(crate::window::normalize_requested_folder(Some("".into()), Some("wsl")), Some(String::new()));
    assert_eq!(crate::window::normalize_requested_folder(Some("/tmp/proj".into()), Some("wsl")), Some("/tmp/proj".into()));
}

#[test]
fn terminal_folders_retry_only_definite_spawn_failures_in_home() {
    let failed = |message| anyhow::Error::new(crate::hc::RpcError(serde_json::json!({"message": message, "data": {"kind": "spawn_failed"}})));
    let mut folders = Vec::new();
    let result = crate::window::run_following_folder("deleted".into(), true, None, |folder| {
        folders.push(folder.clone());
        if folder.as_deref() == Some("deleted") { Err(failed("invalid directory")) } else { Ok("t2".into()) }
    }).unwrap();
    assert_eq!(folders, vec![Some("deleted".into()), Some(crate::window::home())]);
    assert_eq!(result, ("t2".into(), crate::window::home()));
    let result = crate::window::run_following_folder("/remote/deleted".into(), true, Some("remote"), |folder| {
        if folder.is_some() { Err(failed("invalid directory")) } else { Ok("remote/t2".into()) }
    }).unwrap();
    assert_eq!(result, ("remote/t2".into(), String::new()));
    for (follow, folder, message) in [(false, "explicit", "invalid directory"), (true, "", "invalid directory"), (true, "inherited", "the holder did not answer")] {
        let mut calls = 0;
        assert!(crate::window::run_following_folder(folder.into(), follow, None, |_| { calls += 1; Err(failed(message)) }).is_err());
        assert_eq!(calls, 1);
    }
    let mut calls = 0;
    assert!(crate::window::run_following_folder("inherited".into(), true, None, |_| { calls += 1; Err(anyhow::anyhow!("lost the core")) }).is_err());
    assert_eq!(calls, 1);
    let mut calls = 0;
    let result = crate::window::run_following_folder("existing".into(), true, None, |_| { calls += 1; Ok("t1".into()) }).unwrap();
    assert_eq!(calls, 1);
    assert_eq!(result, ("t1".into(), "existing".into()));
    let mut calls = 0;
    let error = crate::window::run_following_folder("deleted".into(), true, None, |_| { calls += 1; Err(failed(if calls == 1 { "first" } else { "second" })) }).unwrap_err();
    assert_eq!(calls, 2);
    assert!(error.to_string().contains("second"));
}

#[test]
fn new_spaces_follow_the_persons_active_machine_but_keep_explicit_targets() {
    use serde_json::json;
    let mut model = crate::model::Model::default();
    assert_eq!(crate::window::new_space_machine(&json!({}), true, &model), None);
    model.add_space("remote", "", "", crate::model::Tab::new("tab", "", "pane", "second/t1"));
    model.space_mut("remote").unwrap().machine = Some("second".into());
    for args in [json!({}), json!({"machine": null})] {
        assert_eq!(crate::window::new_space_machine(&args, true, &model).as_deref(), Some("second"));
        assert_eq!(crate::window::new_space_machine(&args, false, &model), None);
    }
    for person in [true, false] {
        assert_eq!(crate::window::new_space_machine(&json!({"machine": "other"}), person, &model).as_deref(), Some("other"));
        assert_eq!(crate::window::new_space_machine(&json!({"machine": ""}), person, &model), None);
    }
    model.add_space("local", "", "", crate::model::Tab::new("local-tab", "", "local-pane", "t1"));
    assert_eq!(crate::window::new_space_machine(&json!({}), true, &model), None);
    model.active = Some("remote".into());
    assert_eq!(crate::window::new_space_machine(&json!({}), true, &model).as_deref(), Some("second"));
}

#[gpui::test]
fn image_invalidation_drops_cached_atlas_tiles_without_loading_missing_assets(cx: &mut TestAppContext) {
    use gpui::{ImgResourceLoader, Resource};
    let temp = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
    let home = temp.join(format!("herdr-image-atlas-test-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let file = home.join("image.gif");
    let mut encoder = image::codecs::gif::GifEncoder::new(std::fs::File::create(&file).unwrap());
    for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
        encoder.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba(color)))).unwrap();
    }
    drop(encoder);
    let resource = Resource::Path(file.into());
    cx.update(|cx| { cx.fetch_asset::<ImgResourceLoader>(&resource); });
    cx.background_executor.run_until_parked();
    let old = cx.update(|cx| cx.cached_asset::<ImgResourceLoader>(&resource)).unwrap().unwrap();
    let context = cx.add_empty_window();
    let displayed = old.clone();
    assert_eq!(old.frame_count(), 1);
    context.draw(point(px(0.0), px(0.0)), size(px(20.0), px(20.0)), move |_, _| {
        gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
            for frame in 0..displayed.frame_count() {
                window.paint_image(bounds, bounds, gpui::Corners::default(), displayed.clone(), frame, false).unwrap();
            }
        }).size_full()
    });
    context.update(|window, cx| {
        assert!(window.has_image_atlas_entry(&old));
        crate::window::invalidate_image(&resource, window, cx);
        assert!(!window.has_image_atlas_entry(&old));
        assert!(!cx.has_asset::<ImgResourceLoader>(&resource));
        let missing = Resource::Embedded("mods/missing.png".into());
        crate::window::invalidate_image(&missing, window, cx);
        assert!(!cx.has_asset::<ImgResourceLoader>(&missing));
    });
    std::fs::remove_dir_all(home).unwrap();
}

#[gpui::test]
fn still_image_cache_is_bounded_and_avoids_repeat_downloads(cx: &mut TestAppContext) {
    use gpui::{ImgResourceLoader, Resource, http_client::{AsyncBody, FakeHttpClient, Response}};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let bytes = bytes.into_inner();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    cx.update(|cx| cx.set_http_client(FakeHttpClient::create(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        let bytes = bytes.clone();
        async move { Ok(Response::builder().status(200).body(AsyncBody::from(bytes)).unwrap()) }
    })));
    let context = cx.add_empty_window();
    context.deactivate_window();
    let sources: Vec<_> = (0..130).map(|id| Resource::Uri(format!("http://images.test/{id}.png").into())).collect();
    for source in &sources {
        context.update(|_, cx| { cx.fetch_asset::<ImgResourceLoader>(source); });
        context.run_until_parked();
    }
    context.update(|window, cx| { window.draw(cx).clear(cx); });
    assert_eq!(context.update(|_, cx| sources.iter().filter(|source| cx.has_asset::<ImgResourceLoader>(source)).count()), 128);
    let retained = sources.last().unwrap();
    assert!(context.update(|_, cx| cx.fetch_asset::<ImgResourceLoader>(retained)).unwrap().is_ok());
    assert_eq!(requests.load(Ordering::SeqCst), 130);
    assert!(!context.update(|_, cx| cx.has_asset::<ImgResourceLoader>(&sources[0])));
    context.update(|window, cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        window.remove_window();
    });
}

#[gpui::test]
fn closing_last_window_releases_many_animation_sources_in_one_call(cx: &mut TestAppContext) {
    use gpui::{ImgResourceLoader, Resource, img};
    use std::sync::Arc;
    struct Images(Vec<Resource>);
    impl Render for Images {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().children(self.0.iter().enumerate().map(|(id, source)| {
                img(gpui::ImageSource::Resource(source.clone())).id(id).size_4()
            }))
        }
    }
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
            encoder.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba(color)))).unwrap();
        }
    }
    let temp = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
    let dir = temp.join(format!("herdr-many-images-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources: Vec<_> = (0..24).map(|id| {
        let path = dir.join(format!("{id}.gif"));
        std::fs::write(&path, &gif).unwrap();
        Resource::Path(path.into())
    }).collect();
    let (_, context) = cx.add_window_view(|_, _| Images(sources.clone()));
    context.deactivate_window();
    context.run_until_parked();
    let mut images = context.update(|window, _| window.displayed_images());
    assert_eq!(images.iter().filter(|image| image.frame_count() == 2).count(), 24);
    images.extend(context.update(|_, cx| sources.iter().map(|source| cx.cached_asset::<ImgResourceLoader>(source).unwrap().unwrap()).collect::<Vec<_>>()));
    let weak: Vec<_> = images.iter().map(Arc::downgrade).collect();
    drop(images);
    context.update(|window, cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        window.remove_window();
    });
    assert!(weak.iter().all(|image| image.upgrade().is_none()), "one close must release every animation and its source regardless of hash order");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn image_tiles_wait_for_both_scenes_before_retiring(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let context = cx.add_empty_window();
    let image = Arc::new(gpui::RenderImage::new((0..3).map(|red| {
        image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba([red, 0, 0, 255])))
    }).collect::<smallvec::SmallVec<[_; 1]>>()));
    for frame in 0..3 {
        let painted = image.clone();
        context.draw(point(px(0.), px(0.)), size(px(20.), px(20.)), move |_, _| {
            gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                window.paint_image(bounds, bounds, gpui::Corners::default(), painted.clone(), frame, false).unwrap();
            }).size_full()
        });
        for previous in 0..=frame {
            assert_eq!(context.update(|window, _| window.has_image_frame_atlas_entry(&image, previous)), previous + 1 >= frame);
        }
    }
}

#[gpui::test]
fn clipped_images_do_not_upload(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let context = cx.add_empty_window();
    let image = Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])))
    ]));
    for mask in [
        gpui::Bounds::new(point(px(50.), px(50.)), size(px(10.), px(10.))),
        gpui::Bounds::new(point(px(0.), px(0.)), size(px(0.), px(0.))),
    ] {
        for _ in 0..2 {
            let painted = image.clone();
            context.draw(point(px(0.), px(0.)), size(px(20.), px(20.)), move |_, _| {
                gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                    window.with_content_mask(Some(gpui::ContentMask { bounds: mask }), |window| {
                        window.paint_image(bounds, bounds, gpui::Corners::default(), painted.clone(), 0, false).unwrap();
                    });
                }).size_full()
            });
            assert!(!context.update(|window, _| window.has_image_frame_atlas_entry(&image, 0)));
        }
    }
    let painted = image.clone();
    context.draw(point(px(0.), px(0.)), size(px(20.), px(20.)), move |_, _| {
        gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
            window.paint_image(bounds, bounds, gpui::Corners::default(), painted.clone(), 0, false).unwrap();
        }).size_full()
    });
    assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&image, 0)));
}

#[gpui::test]
fn background_images_stay_warm_and_release_animations(cx: &mut TestAppContext) {
    use gpui::{AssetSource as _, ImgResourceLoader, Resource, img};
    use std::sync::Arc;
    struct ImageProbe { source: Option<Resource>, animate: bool }
    impl Render for ImageProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut element = div().size_full();
            if let Some(source) = &self.source {
                element = element.child(img(gpui::ImageSource::Resource(source.clone())).size_4());
                if self.animate {
                    element = element.child(img(gpui::ImageSource::Resource(source.clone())).id("animated").size_4());
                }
            }
            element
        }
    }
    let temp = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
    let home = temp.join(format!("herdr-image-release-test-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let gif = home.join("animated.gif");
    let png = home.join("still.png");
    let mut encoder = image::codecs::gif::GifEncoder::new(std::fs::File::create(&gif).unwrap());
    for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
        encoder.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba(color)))).unwrap();
    }
    drop(encoder);
    image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])).save(&png).unwrap();
    let assets = gpui_shell::AppAssets::new(home.clone());
    assert_eq!(
        assets.image_resource(&Resource::Path(gif.clone().into())),
        Resource::Path(gif.clone().into())
    );
    let (view, cx) = cx.add_window_view(|_, _| ImageProbe { source: None, animate: false });
    cx.deactivate_window();
    for file in [&gif, &png, &gif] {
        let resource = Resource::Path(file.clone().into());
        view.update(cx, |view, cx| { view.source = Some(resource.clone()); cx.notify(); });
        cx.run_until_parked();
        let image = cx.update(|_, cx| cx.cached_asset::<ImgResourceLoader>(&resource)).unwrap().unwrap();
        assert_eq!(image.frame_count(), 1);
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
        assert!(cx.update(|window, _| window.has_image_frame_atlas_entry(&image, 0)));
        if file == &gif {
            view.update(cx, |view, cx| { view.animate = true; cx.notify(); });
            cx.run_until_parked();
            let animation = cx.update(|window, _| window.displayed_images().into_iter().find(|image| image.frame_count() == 2)).unwrap();
            assert_eq!(animation.as_bytes(0).unwrap().as_ptr(), image.as_bytes(0).unwrap().as_ptr());
            let weak_animation = Arc::downgrade(&animation);
            drop(animation);
            view.update(cx, |view, cx| { view.animate = false; cx.notify(); });
            cx.run_until_parked();
            assert!(weak_animation.upgrade().is_none(), "a still background must not keep animation pixels");
            assert!(cx.update(|window, _| window.has_image_frame_atlas_entry(&image, 0)));
        }
        let weak = Arc::downgrade(&image);
        drop(image);
        view.update(cx, |view, cx| { view.source = None; cx.notify(); });
        cx.run_until_parked();
        assert!(weak.upgrade().is_some(), "still pixels stay warm for layout switches");
        view.update(cx, |view, cx| { view.source = Some(resource.clone()); cx.notify(); });
        cx.update(|window, cx| { window.draw(cx).clear(cx); });
        let warm = cx.update(|_, cx| cx.cached_asset::<ImgResourceLoader>(&resource)).unwrap().unwrap();
        assert!(Arc::ptr_eq(&warm, &weak.upgrade().unwrap()));
        assert!(cx.update(|window, _| window.has_image_frame_atlas_entry(&warm, 0)));
        drop(warm);
    }
    // Leave both the source and animation unowned in the same close operation.
    view.update(cx, |view, cx| { view.animate = true; cx.notify(); });
    cx.run_until_parked();
    let images = cx.update(|window, _| window.displayed_images());
    let weak: Vec<_> = images.iter().map(Arc::downgrade).collect();
    assert!(images.iter().any(|image| image.frame_count() == 2));
    drop(images);
    cx.update(|window, cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        window.remove_window();
    });
    assert!(weak.iter().all(|image| image.upgrade().is_none()), "closing the last window must prune in dependency order without another draw");
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn directory_changes_include_nested_assets() {
    let temp = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
    let home = temp.join(format!("herdr-image-directory-test-{}", std::process::id()));
    std::fs::create_dir_all(home.join("mods/probe/nested")).unwrap();
    std::fs::write(home.join("mods/probe/nested/icon.svg"), "svg").unwrap();
    for ignored in ["node_modules/pkg", ".git"] {
        std::fs::create_dir_all(home.join("mods/probe").join(ignored)).unwrap();
        std::fs::write(home.join("mods/probe").join(ignored).join("logo.svg"), "svg").unwrap();
    }
    let changed = vec![std::path::PathBuf::from("mods/probe")];
    // A repeated root and a covered child are walked once.
    let events = [changed[0].clone(), changed[0].clone(), "mods/probe/nested".into()];
    let paths = crate::window::changed_asset_paths(&home, &events);
    assert!(paths.contains(&std::path::PathBuf::from("mods/probe/nested/icon.svg")));
    assert!(paths.contains(&changed[0]));
    assert!(!paths.iter().any(|p| p.to_string_lossy().contains("node_modules") || p.to_string_lossy().contains(".git")));
    assert_eq!(paths.iter().filter(|p| p.ends_with("icon.svg")).count(), 1);
    std::fs::remove_dir_all(&home).unwrap();
    assert_eq!(crate::window::changed_asset_paths(&home, &changed), changed);
}

#[test]
fn asset_cache_keys_match_file_events_without_requiring_the_file() {
    use gpui_shell::AppAssets;
    let expected = AppAssets::cache_key("mods/probe/icon.svg");
    for alias in ["./mods/probe/icon.svg", "/mods/probe/icon.svg", "mods//probe/./icon.svg"] {
        assert_eq!(AppAssets::cache_key(alias), expected);
    }
    // Traversal remains invalid, rather than becoming a valid cache hit.
    assert_eq!(AppAssets::cache_key("mods/probe/../icon.svg").as_ref(), "mods/probe/../icon.svg");
    #[cfg(windows)]
    assert_eq!(AppAssets::cache_key(r"mods\probe\icon.svg"), expected);
}

#[test]
fn svg_invalidation_removes_every_size_but_preserves_other_assets() {
    use gpui::{AtlasKey, DevicePixels, HeadlessAtlas, PlatformAtlas, RenderSvgParams, Size};
    let atlas = HeadlessAtlas::default();
    let key = |path: &str, size| AtlasKey::Svg(RenderSvgParams {
        path: path.to_owned().into(), size: Size::new(DevicePixels(size), DevicePixels(size)),
    });
    let keys = [key("icons/icon.svg", 16), key("icons/icon.svg", 32), key("icons/nested/icon.svg", 16), key("icons-other/icon.svg", 16), AtlasKey::Image(gpui::RenderImageParams { image_id: gpui::ImageId(1), frame_index: 0 })];
    let mut build = || Ok(Some((Size::new(DevicePixels(1), DevicePixels(1)), std::borrow::Cow::Borrowed(&[255u8][..]))));
    let tiles: Vec<_> = keys.iter().map(|key| atlas.get_or_insert_with(key.clone(), &mut build).unwrap().unwrap()).collect();
    atlas.remove_svg("icons");
    atlas.remove_svg("icons");
    for (index, key) in keys.iter().enumerate() {
        assert_eq!(atlas.contains(key), index >= 3);
        let tile = atlas.get_or_insert_with(key.clone(), &mut build).unwrap().unwrap();
        assert_eq!(tile == tiles[index], index >= 3);
    }
}

#[test]
fn agent_commands_keep_arguments_out_of_shell_source() {
    let cmd = vec!["agent".to_owned(), "a 'quoted' task; $(not-a-command)\nnext line".to_owned(), "".to_owned()];
    for login in [false, true] {
        for sh in ["/bin/bash", "/bin/zsh", "/bin/sh", "/bin/dash", "/bin/fish"] {
            let run = crate::window::unix_agent_argv(sh.into(), cmd.clone(), login, true);
            assert_eq!(run[0], sh);
            assert_eq!(run[1], if login { "-lic" } else { "-ic" });
            assert_eq!(run[3], sh);
            assert_eq!(run[4..], cmd);
            let expected = match (sh.ends_with("/fish"), login) {
                (true, true) => "command $argv[2..]; exec $argv[1] -li",
                (true, false) => "command $argv[2..]; exec $argv[1] -i",
                (false, true) => "\"$@\"; exec \"$0\" -li",
                (false, false) => "\"$@\"; exec \"$0\" -i",
            };
            assert_eq!(run[2], expected);
            // Whatever the wrapper, a pane shows the agent it runs, not the shell.
            let cursor_agent = crate::window::unix_agent_argv(sh.into(), vec!["cursor-agent".into()], login, true);
            assert_eq!(crate::programs::of(None, &cursor_agent)["key"], "cursor", "{cursor_agent:?}");
            let agent = crate::window::unix_agent_argv(sh.into(), vec!["grok".into()], login, true);
            assert_eq!(crate::programs::of(None, &agent)["key"], "grok", "{agent:?}");
        }
    }
}

#[test]
fn cli_agent_argv_passes_prompt_interactive_to_agy_and_formats_model_effort() {
    // Antigravity (`agy`) rejects positional prompt arguments; must receive `--prompt-interactive`.
    let agy_default = crate::window::build_cli_agent_argv(
        vec!["agy".into(), "--dangerously-skip-permissions".into()],
        None,
        None,
        Some("markdown 的预览页面能否增加行数和批注功能"),
    );
    assert_eq!(
        agy_default,
        vec![
            "agy",
            "--dangerously-skip-permissions",
            "--prompt-interactive",
            "markdown 的预览页面能否增加行数和批注功能",
        ]
    );

    // Antigravity with variant model (effort already embedded in slug) omits redundant `--effort`.
    let agy_variant = crate::window::build_cli_agent_argv(
        vec!["agy".into(), "--dangerously-skip-permissions".into()],
        Some("gemini-4-carbon-high"),
        Some("high"),
        Some("check diff"),
    );
    assert_eq!(
        agy_variant,
        vec![
            "agy",
            "--dangerously-skip-permissions",
            "--model",
            "gemini-4-carbon-high",
            "--prompt-interactive",
            "check diff",
        ]
    );

    // Antigravity with default model + explicit effort passes `--effort`.
    let agy_effort_only = crate::window::build_cli_agent_argv(
        vec!["/home/u/.local/bin/agy.real".into(), "--dangerously-skip-permissions".into()],
        None,
        Some("xhigh"),
        Some("- leading dash prompt"),
    );
    assert_eq!(
        agy_effort_only,
        vec![
            "/home/u/.local/bin/agy.real",
            "--dangerously-skip-permissions",
            "--effort",
            "xhigh",
            "--prompt-interactive",
            "- leading dash prompt",
        ]
    );

    // Claude passes `--model`, `--effort`, and positional prompt.
    let claude = crate::window::build_cli_agent_argv(
        vec!["claude".into(), "--dangerously-skip-permissions".into()],
        Some("opus"),
        Some("high"),
        Some("fix tests"),
    );
    assert_eq!(
        claude,
        vec!["claude", "--dangerously-skip-permissions", "--model", "opus", "--effort", "high", "fix tests"]
    );

    // Codex passes `--model`, `-c model_reasoning_effort=...`, and positional prompt.
    let codex = crate::window::build_cli_agent_argv(
        vec!["codex".into(), "--no-daemon".into()],
        Some("gpt-5.4"),
        Some("xhigh"),
        Some("refactor parser"),
    );
    assert_eq!(
        codex,
        vec!["codex", "--no-daemon", "--model", "gpt-5.4", "-c", "model_reasoning_effort=xhigh", "refactor parser"]
    );

    // Cursor CLI expects hyphenated effort slugs (`--model gpt-5.4-high` / `grok-4.7-high-fast`)
    // rather than ACP bracket overrides (`grok-4.7[effort=high]`) or an unknown `--effort` flag.
    let cursor = crate::window::build_cli_agent_argv(
        vec!["cursor-agent".into(), "--yolo".into(), "--trust".into()],
        Some("grok-4.7"),
        Some("high"),
        Some("audit types"),
    );
    assert_eq!(
        cursor,
        vec!["cursor-agent", "--yolo", "--trust", "--model", "grok-4.7-high", "audit types"]
    );
    let cursor_fast = crate::window::build_cli_agent_argv(
        vec!["cursor-agent".into(), "--yolo".into(), "--trust".into()],
        Some("grok-4.7-fast"),
        Some("xhigh"),
        None,
    );
    assert_eq!(
        cursor_fast,
        vec!["cursor-agent", "--yolo", "--trust", "--model", "grok-4.7-xhigh-fast"]
    );
    let cursor_bracket = crate::window::build_cli_agent_argv(
        vec!["cursor-agent".into(), "--yolo".into(), "--trust".into()],
        Some("grok-4.7[effort=high]"),
        None,
        None,
    );
    assert_eq!(
        cursor_bracket,
        vec!["cursor-agent", "--yolo", "--trust", "--model", "grok-4.7-high"]
    );

    // Grok CLI accepts `--model` and `--reasoning-effort`.
    let grok = crate::window::build_cli_agent_argv(
        vec!["grok".into(), "--always-approve".into()],
        Some("ergou-grok-4.6"),
        Some("high"),
        Some("audit types"),
    );
    assert_eq!(
        grok,
        vec!["grok", "--always-approve", "--model", "ergou-grok-4.6", "--reasoning-effort", "high", "audit types"]
    );

    // ZCode rejects `--model` / `--effort` and reads a bare first word as a subcommand, not a message.
    let zcode = crate::window::build_cli_agent_argv(
        vec!["zcode".into(), "--mode".into(), "yolo".into()],
        Some("glm-5.4"),
        Some("high"),
        Some("audit types"),
    );
    assert_eq!(zcode, vec!["zcode", "--mode", "yolo"]);
}

#[cfg(unix)]
#[test]
fn other_shells_run_the_command_on_the_app_path_then_return_to_the_shell() {
    use std::os::unix::fs::PermissionsExt;
    let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
    let dir = temp.join(format!("herdr-other-shell-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Stands in for nushell: it would fail on sh syntax, so it only records how it was started.
    let nu = dir.join("nu");
    std::fs::write(&nu, "#!/bin/sh\nprintf 'shell:%s\\n' \"$@\"\n").unwrap();
    std::fs::set_permissions(&nu, std::fs::Permissions::from_mode(0o755)).unwrap();
    let task = "a 'quoted' task; $(not-a-command)\nnext line";
    // `env` is found only on this PATH, not on the PATH the terminal starts with.
    let cmd = vec!["env".to_owned(), "printf".to_owned(), "[%s]\n".to_owned(), task.to_owned(), "".to_owned()];
    for login in [false, true] {
        let run = crate::window::unix_agent_argv(nu.to_string_lossy().into(), cmd.clone(), login, true);
        let out = std::process::Command::new(&run[0]).args(&run[1..]).env("PATH", "/nonexistent").output().unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("[{task}]\n[]\nshell:-i\n"));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A split's program runs after your rc files (their PATH), then the shell
/// becomes it: its exit code ends the pane, a missing one fails as the core's does.
#[cfg(unix)]
#[test]
fn a_split_program_replaces_your_shell() {
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};
    let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
    let home = temp.join(format!("herdr-split-shell-test-{}", std::process::id()));
    std::fs::create_dir_all(home.join("rc bin")).unwrap();
    std::fs::create_dir_all(home.join(".config/fish")).unwrap();
    let rc = "case $- in *i*) export PATH=\"$HOME/rc bin:$PATH\";; esac\n";
    for file in [".bashrc", ".zshrc", ".profile", ".bash_profile", ".zprofile"] {
        std::fs::write(home.join(file), rc).unwrap();
    }
    std::fs::write(home.join(".config/fish/config.fish"), "if status is-interactive\nset -gx PATH \"$HOME/rc bin\" $PATH\nend\n").unwrap();
    let tool = home.join("rc bin/rc-tool");
    std::fs::write(&tool, "#!/bin/sh\nprintf '<%s>\\n' \"$@\"\nexit 7\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let arg = "a 'quoted' $HOME; $(not-a-command)\nnext line";
    let run = |argv: Vec<String>| {
        let mut cmd = std::process::Command::new(&argv[0]);
        cmd.args(&argv[1..]).env_clear().env("HOME", &home).env("ZDOTDIR", &home)
            .env("PATH", "/usr/bin:/bin").env("TERM", "dumb").stdin(std::process::Stdio::null());
        unsafe extern "C" {
            fn setsid() -> std::ffi::c_int;
        }
        // Interactive shells otherwise take the test runner's terminal.
        unsafe { cmd.pre_exec(|| if setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
        cmd.output().unwrap()
    };
    for sh in ["/bin/bash", "/bin/sh", "/bin/zsh", "/usr/bin/fish"] {
        if !std::path::Path::new(sh).exists() {
            continue;
        }
        // dash reads no rc file unless it is a login shell.
        for login in [sh.ends_with("/sh"), true] {
            let out = run(crate::window::unix_agent_argv(sh.into(), vec!["rc-tool".into(), arg.into(), "".into()], login, false));
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(stdout.ends_with(&format!("<{arg}>\n<>\n")), "{sh}: {stdout:?} {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(out.status.code(), Some(7), "{sh}");
            let out = run(crate::window::unix_agent_argv(sh.into(), vec!["no-such-program".into()], login, false));
            assert_eq!(out.status.code(), Some(127), "{sh}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("cannot start \"no-such-program\": No such file or directory"), "{sh}: {}", String::from_utf8_lossy(&out.stderr));
            // Until the shell becomes it, a pane shows the agent, not the shell.
            let cursor_agent = crate::window::unix_agent_argv(sh.into(), vec!["cursor-agent".into()], login, false);
            assert_eq!(crate::programs::of(None, &cursor_agent)["key"], "cursor", "{cursor_agent:?}");
            let agent = crate::window::unix_agent_argv(sh.into(), vec!["grok".into()], login, false);
            assert_eq!(crate::programs::of(None, &agent)["key"], "grok", "{agent:?}");
        }
    }
    // A shell that can't parse the wrapper (nushell): the program as given.
    let cmd = vec!["rc-tool".to_owned(), arg.to_owned()];
    assert_eq!(crate::window::unix_agent_argv("/usr/bin/nu".into(), cmd.clone(), false, false), cmd);
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn early_launch_failures_show_exit_code_and_last_output_lines() {
    let mut record = serde_json::json!({"reason":"exited", "exit_code":127, "created_ms":1000, "finished_ms":3000});
    assert_eq!(crate::window::launch_failure(&record, || "old\none\ntwo\nthree\nfour\nfive\n\n".into()).as_deref(), Some("Exit code 127\none\ntwo\nthree\nfour\nfive"));
    assert_eq!(crate::window::launch_failure(&record, String::new).as_deref(), Some("Exit code 127"));
    record["exit_code"] = 0.into();
    assert!(crate::window::launch_failure(&record, String::new).is_none());
    record["exit_code"] = 1.into();
    record["finished_ms"] = 3001.into();
    assert!(crate::window::launch_failure(&record, String::new).is_none());
    record["finished_ms"] = 999.into();
    assert!(crate::window::launch_failure(&record, String::new).is_none());
    record["finished_ms"] = 2000.into();
    record["reason"] = "killed".into();
    assert!(crate::window::launch_failure(&record, String::new).is_none());
    assert!(crate::window::launch_failure(&serde_json::Value::Null, String::new).is_none());
}
