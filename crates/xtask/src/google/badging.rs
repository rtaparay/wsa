// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The lines of `aapt2 dump badging` the commands look at.

/// The text between `before` and the next quote, for the last `before` in `line` that has one.
fn quoted_after<'a>(line: &'a str, before: &str) -> Option<&'a str> {
    line.rmatch_indices(before)
        .find_map(|(at, _)| Some(line[at + before.len()..].split_once('\'')?.0))
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The lowest Android version (API level) the app runs on: `minSdkVersion:'35'` (aapt2 before:
/// `sdkVersion:'35'`).
pub fn min_sdk(badging: &str) -> Option<u32> {
    badging.lines().find_map(|line| {
        let rest = ["sdkVersion:'", "minSdkVersion:'", "SdkVersion:'", "minsdkVersion:'"]
            .iter()
            .find_map(|name| line.strip_prefix(name))?;
        let sdk = rest.split_once('\'')?.0;
        digits(sdk).then(|| sdk.parse().ok())?
    })
}

pub fn version_name(badging: &str) -> Option<&str> {
    badging.lines().find_map(|line| quoted_after(line, "versionName='"))
}

/// The first `versionCode='<digits>'`.
pub fn version_code(badging: &str) -> Option<&str> {
    badging
        .match_indices("versionCode='")
        .filter_map(|(at, name)| Some(badging[at + name.len()..].split_once('\'')?.0))
        .find(|code| digits(code))
}

pub fn package(badging: &str) -> Option<&str> {
    badging
        .lines()
        .find_map(|line| Some(line.strip_prefix("package: name='")?.split_once('\'')?.0))
}

/// Whether the APK has native libraries for `abi`, as its main or an alternative set.
pub fn has_native_code(badging: &str, abi: &str) -> bool {
    badging.lines().any(|line| {
        let line = line.strip_prefix("alt-").unwrap_or(line);
        line.strip_prefix("native-code: ")
            .is_some_and(|abis| abis.contains(&format!("'{abi}'")))
    })
}

/// Whether the 32-bit x86 libraries are the alternative to the 64-bit ones.
pub fn has_alternative_x86(badging: &str) -> bool {
    badging.contains("alt-native-code: 'x86'")
}

/// The lines `<kind>: name='<library>' version='<digits>'`: the library and its version.
fn libraries<'a>(badging: &'a str, kind: &str) -> Vec<(&'a str, &'a str)> {
    let read = |line: &'a str| {
        let rest = line.strip_prefix(kind)?.strip_prefix(": name='")?;
        let (name, rest) = rest.split_once('\'')?;
        let version = rest.strip_prefix(" version='")?.split_once('\'')?.0;
        (!name.is_empty() && digits(version)).then_some((name, version))
    };
    badging.lines().filter_map(read).collect()
}

/// The static shared library the APK is.
pub fn static_library(badging: &str) -> Option<(&str, &str)> {
    libraries(badging, "static-library").first().copied()
}

/// The static shared libraries the app loads, each in exactly one version.
pub fn uses_static_libraries(badging: &str) -> Vec<(&str, &str)> {
    libraries(badging, "uses-static-library")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME: &str = "package: name='com.android.chrome' versionCode='661303833' versionName='132.0.1' \
        platformBuildVersionName='15' compileSdkVersion='35' compileSdkVersionCodename='15'\n\
        minSdkVersion:'29'\ntargetSdkVersion:'35'\n\
        uses-static-library: name='com.google.android.trichromelibrary' version='661303833' certDigest='32a2'\n\
        native-code: 'x86_64'\nalt-native-code: 'x86'\n";

    #[test]
    fn reads_what_aapt2_says() {
        assert_eq!(min_sdk(CHROME), Some(29));
        assert_eq!(min_sdk("sdkVersion:'35'\n"), Some(35));
        assert_eq!(min_sdk("targetSdkVersion:'35'\n"), None);
        assert_eq!(version_name(CHROME), Some("132.0.1"));
        assert_eq!(version_code(CHROME), Some("661303833"));
        assert_eq!(package(CHROME), Some("com.android.chrome"));
        assert!(has_alternative_x86(CHROME));
        assert!(has_native_code(CHROME, "x86") && has_native_code(CHROME, "x86_64"));
        assert!(!has_native_code("native-code: 'armeabi-v7a'", "arm64-v8a"));
        assert!(has_native_code("native-code: 'arm64-v8a' 'x86'", "arm64-v8a"));
        let trichrome = ("com.google.android.trichromelibrary", "661303833");
        assert_eq!(uses_static_libraries(CHROME), [trichrome]);
        assert_eq!(static_library(CHROME), None);
        let library = "static-library: name='com.google.android.trichromelibrary' version='661303833' versionMajor='0'";
        assert_eq!(static_library(library), Some(trichrome));
        assert!(uses_static_libraries(library).is_empty());
    }
}
