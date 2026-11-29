use ashpd::desktop::screenshot::Screenshot as PortalScreenshot;
use snag_core::{export::decode_png, geometry::ScaleFactor, platform::Screenshot};
use std::{error::Error, fs, path::Path};

pub fn capture() -> Result<Screenshot, Box<dyn Error>> {
    let request = PortalScreenshot::request().interactive(false).modal(false);
    let result = ashpd::zbus::block_on(request.send())?.response()?;
    let path = crate::file_uri::local_path(result.uri().as_str())?;
    read_screenshot(&path)
}

fn read_screenshot(path: &Path) -> Result<Screenshot, Box<dyn Error>> {
    let data = fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let _ = fs::remove_file(path);
    Ok(Screenshot {
        image: decode_png(&data)?,
        scale: ScaleFactor::ONE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;
    use snag_core::export::ExportError;

    #[test]
    fn removes_successfully_read_file_when_png_decode_fails() {
        let dir = TempDir::new();
        let path = dir.0.join("screenshot.png");
        fs::write(&path, b"invalid PNG").unwrap();
        let error = read_screenshot(&path).unwrap_err();
        assert!(error.is::<ExportError>(), "{error}");
        assert!(!path.try_exists().unwrap());
    }
}
