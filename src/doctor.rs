//! `soil doctor`: what works here, and what the user has to turn on.

use serde_json::json;

use crate::desktop::Desktop;

pub struct Report {
    pub text: String,
    pub json: String,
    pub ok: bool,
}

pub fn examine(desktop: &dyn Desktop) -> Report {
    let status = desktop.status();
    let allowed = status.screen_recording != Some(false) && status.accessibility != Some(false);
    let displays = desktop.displays();
    // Without the permission macOS gives a picture of the empty desktop, which proves nothing.
    let capture =
        (allowed && !status.locked).then(|| desktop.capture(0).map(|f| f.image.dimensions()));
    let windows = desktop.windows().map(|w| w.len());
    let ok = allowed && !status.locked && displays.is_ok() && matches!(capture, Some(Ok(_)));

    let yes_no = |permission: Option<bool>| match permission {
        Some(true) => "allowed",
        Some(false) => "NOT ALLOWED",
        None => "not needed on this system",
    };
    let mut lines = vec![
        format!(
            "Soil {} on {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        ),
        format!("Screen recording: {}", yes_no(status.screen_recording)),
        format!("Accessibility:    {}", yes_no(status.accessibility)),
        format!(
            "Screen locked:    {}",
            if status.locked { "yes" } else { "no" }
        ),
    ];
    match &displays {
        Ok(all) => lines.extend(all.iter().enumerate().map(|(i, d)| {
            format!(
                "Display {}:        {} x {} at {}, {}, scale {}{}",
                i + 1,
                d.area.width,
                d.area.height,
                d.area.x,
                d.area.y,
                d.scale,
                if d.main { ", main" } else { "" }
            )
        })),
        Err(e) => lines.push(format!("Displays:         {e}")),
    }
    lines.push(match &capture {
        Some(Ok((w, h))) => format!("Test screenshot:  {w} x {h} pixels"),
        Some(Err(e)) => format!("Test screenshot:  FAILED: {e}"),
        None => "Test screenshot:  skipped".into(),
    });
    lines.push(match &windows {
        Ok(n) => format!("Windows:          {n} open"),
        Err(e) => format!("Windows:          {e}"),
    });
    lines.extend(
        status
            .limits
            .iter()
            .map(|l| format!("Limit:            {l}")),
    );
    if !allowed {
        lines.push(String::new());
        lines.push(
            "Turn the missing permissions on in System Settings, Privacy & Security. They belong to the app that starts \
             Soil: this report is about the terminal it runs in, and each host app needs its own."
                .into(),
        );
    }
    lines.push(String::new());
    lines.push(if ok {
        "Ready.".into()
    } else {
        "Not ready.".into()
    });

    let json = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "ok": ok,
        "permissions": {
            "screen_recording": status.screen_recording,
            "accessibility": status.accessibility,
        },
        "locked": status.locked,
        "displays": displays.unwrap_or_default(),
        "limits": status.limits,
    });
    Report {
        text: lines.join("\n"),
        json: serde_json::to_string_pretty(&json).unwrap_or_default(),
        ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::fake::Fake;

    #[test]
    fn says_ready_only_when_everything_works() {
        let desktop = Fake::new();
        assert!(examine(&*desktop).ok);
        desktop.with(|s| s.status.accessibility = Some(false));
        let report = examine(&*desktop);
        assert!(!report.ok && report.text.contains("Accessibility:    NOT ALLOWED"));
        assert!(report.json.contains("\"accessibility\": false"));
    }
}
