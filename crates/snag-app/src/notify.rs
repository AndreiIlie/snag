use ashpd::zbus::{Connection, Variant};
use std::{collections::HashMap, error::Error};

pub fn desktop(summary: &str, body: &str) -> Result<(), Box<dyn Error>> {
    // No hints: GNOME Shell closes an app-tied notification as soon as its sender leaves the bus.
    let hints: HashMap<&str, Variant> = HashMap::new();
    ashpd::zbus::block_on(async {
        Connection::session()
            .await?
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "Snag",
                    0u32,
                    "snag",
                    summary,
                    body,
                    Vec::<&str>::new(),
                    hints,
                    -1i32,
                ),
            )
            .await
    })?;
    Ok(())
}
