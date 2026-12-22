mod api;
mod app;
mod diff;
mod sidecar;
mod terminal;

use api::ApiClient;
use app::MulitGitApp;
use gpui_kit::*;
use sidecar::Sidecar;
use std::sync::Arc;

fn main() {
    let sidecar = match Sidecar::start_or_connect() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("MulitGit GPUI 启动失败：{err:#}");
            std::process::exit(1);
        }
    };

    let api = Arc::new(
        ApiClient::new(sidecar.base_url.clone()).expect("初始化 MulitGit API 客户端失败"),
    );

    // Keep sidecar alive for the entire lifetime of the GPUI event loop.
    let _sidecar_guard = sidecar;

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
            let api = api.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("MulitGit".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| MulitGitApp::new(api, window, cx)),
            )
            .detach_and_log_err(cx);
        });
}
