//! Installed apps, and starting and stopping them.
//!
//! The list of apps comes from lockdown's installation proxy, which reports each app's name, bundle ID,
//! install path and the link schemes it handles. Launching, listing processes and sending signals go through
//! CoreDevice's app service in the tunnel.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context, Result, bail};
use idevice::{
    IdeviceError, IdeviceService, ReadWrite, RsdService, core_device::CoreDeviceServiceClient,
    installation_proxy::InstallationProxyClient, provider::IdeviceProvider,
};
use percent_encoding::percent_decode_str;
use plist::{Dictionary, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub name: String,
    pub bundle_id: String,
    /// Where the app is installed, such as `/Applications/MobileSafari.app`. A process belongs to the app
    /// whose folder holds its executable.
    pub path: String,
    /// Link schemes the app says it opens, in lowercase.
    pub schemes: Vec<String>,
}

const SAFARI: &str = "com.apple.mobilesafari";

/// Every app a person can open, sorted by name.
pub async fn installed(provider: &dyn IdeviceProvider) -> Result<Vec<App>> {
    let mut proxy = InstallationProxyClient::connect(provider)
        .await
        .context("couldn't reach the installation proxy")?;
    let lookup =
        proxy.get_apps(Some("Any"), None).await.context("couldn't list the installed apps")?;
    Ok(parse(lookup))
}

fn parse(lookup: HashMap<String, Value>) -> Vec<App> {
    let mut apps: Vec<App> =
        lookup.into_values().filter_map(|info| app(info.as_dictionary()?)).collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

fn app(info: &Dictionary) -> Option<App> {
    let string = |key: &str| info.get(key).and_then(Value::as_string).filter(|s| !s.is_empty());
    // System services that have no icon carry a "hidden" tag. Several are called "Settings", so they'd make
    // finding apps by name ambiguous.
    let tags = info.get("SBAppTags").and_then(Value::as_array).into_iter().flatten();
    if tags.filter_map(Value::as_string).any(|tag| tag == "hidden") {
        return None;
    }
    let schemes = info
        .get("CFBundleURLTypes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_dictionary()?.get("CFBundleURLSchemes")?.as_array())
        .flatten()
        .filter_map(|s| s.as_string().map(str::to_ascii_lowercase))
        .collect();
    Some(App {
        name: crate::text::plain(string("CFBundleDisplayName").or_else(|| string("CFBundleName"))?),
        bundle_id: string("CFBundleIdentifier")?.to_owned(),
        path: string("Path")?.to_owned(),
        schemes,
    })
}

/// The apps with this bundle ID or name: none, one, or several when two apps share a name. Matching ignores
/// case but is otherwise exact, so a vague name can't open the wrong app.
pub fn find<'a>(apps: &'a [App], name_or_id: &str) -> Vec<&'a App> {
    let by_id: Vec<_> =
        apps.iter().filter(|a| a.bundle_id.eq_ignore_ascii_case(name_or_id)).collect();
    if !by_id.is_empty() {
        return by_id;
    }
    apps.iter().filter(|a| a.name.eq_ignore_ascii_case(name_or_id)).collect()
}

/// The app that opens `url`: Safari for web pages, otherwise the first app that claims the link's scheme.
pub fn for_url<'a>(apps: &'a [App], url: &str) -> Option<&'a App> {
    let (scheme, _) = url.split_once(':')?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme == "http" || scheme == "https" {
        return apps.iter().find(|a| a.bundle_id == SAFARI);
    }
    apps.iter().find(|a| a.schemes.contains(&scheme))
}

/// Whether a process running `executable` (a path or `file://` URL) belongs to `app`.
pub fn owns(app: &App, executable: &str) -> bool {
    // /var is a link to /private/var, and the two lists don't always agree on which one they use.
    fn plain(path: &str) -> &str {
        path.strip_prefix("/private").unwrap_or(path)
    }
    // A URL escapes spaces and other characters that the installed path leaves as they are.
    let executable = match executable.strip_prefix("file://") {
        Some(url) => percent_decode_str(url).decode_utf8_lossy().into_owned(),
        None => executable.to_owned(),
    };
    let folder = plain(app.path.trim_end_matches('/'));
    plain(&executable).strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

/// CoreDevice's app service. idevice has a client for it, but its launch request can't carry a link to open.
pub struct AppService(CoreDeviceServiceClient<Box<dyn ReadWrite>>);

impl RsdService for AppService {
    fn rsd_service_name() -> std::borrow::Cow<'static, str> {
        "com.apple.coredevice.appservice".into()
    }

    async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
        Ok(Self(CoreDeviceServiceClient::new(stream).await?))
    }
}

pub struct Process {
    pub pid: u64,
    pub executable: String,
}

impl AppService {
    /// Brings `bundle_id` to the front, starting it if needed, and has it open `url` if one is given.
    pub async fn launch(&mut self, bundle_id: &str, url: Option<&str>) -> Result<()> {
        let request = launch_request(bundle_id, url);
        match self
            .0
            .invoke_with_plist("com.apple.coredevice.feature.launchapplication", request)
            .await
        {
            Ok(_) => Ok(()),
            Err(e) => Err(e).with_context(|| format!("the iPhone didn't open {bundle_id}")),
        }
    }

    pub async fn processes(&mut self) -> Result<Vec<Process>> {
        let reply = self
            .0
            .invoke_with_plist("com.apple.coredevice.feature.listprocesses", Dictionary::new())
            .await
            .context("couldn't list the running processes")?;
        let tokens =
            reply.as_dictionary().and_then(|d| d.get("processTokens")).and_then(Value::as_array);
        let Some(tokens) = tokens else {
            bail!("the iPhone sent a process list in an unexpected shape")
        };
        Ok(tokens
            .iter()
            .filter_map(|t| {
                let t = t.as_dictionary()?;
                let pid = t.get("processIdentifier")?.as_signed_integer()?;
                let executable =
                    t.get("executableURL")?.as_dictionary()?.get("relative")?.as_string()?;
                Some(Process { pid: u64::try_from(pid).ok()?, executable: executable.to_owned() })
            })
            .collect())
    }

    /// Ends every process of `app`. Returns how many there were.
    pub async fn kill(&mut self, app: &App) -> Result<usize> {
        let pids = self.end(|executable| owns(app, executable)).await?;
        if pids.is_empty() {
            return Ok(0);
        }
        // Wait until they're really gone. Launching an app whose process is still exiting fails.
        for _ in 0..20 {
            if !self.processes().await?.iter().any(|p| pids.contains(&p.pid)) {
                return Ok(pids.len());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("{} didn't quit within 2 seconds", app.name)
    }

    /// Sends SIGKILL to every process whose executable is `chosen`. Returns their process IDs.
    pub async fn end(&mut self, chosen: impl Fn(&str) -> bool) -> Result<Vec<u64>> {
        const SIGKILL: i64 = 9;
        let pids: Vec<u64> = self
            .processes()
            .await?
            .into_iter()
            .filter(|p| chosen(&p.executable))
            .map(|p| p.pid)
            .collect();
        for &pid in &pids {
            let mut process = Dictionary::new();
            process.insert("processIdentifier".into(), Value::from(pid as i64));
            let mut request = Dictionary::new();
            request.insert("process".into(), Value::Dictionary(process));
            request.insert("signal".into(), Value::from(SIGKILL));
            let sent = self
                .0
                .invoke_with_plist("com.apple.coredevice.feature.sendsignaltoprocess", request)
                .await;
            // A process can exit on its own after it was listed.
            if let Err(e) = sent {
                tracing::debug!("couldn't signal process {pid}: {e}");
            }
        }
        Ok(pids)
    }
}

/// The request Xcode sends to launch an app, with `url` as the link for it to open.
fn launch_request(bundle_id: &str, url: Option<&str>) -> Dictionary {
    let mut empty = Vec::new();
    plist::to_writer_binary(&mut empty, &Value::Dictionary(Dictionary::new()))
        .expect("encoding an empty dictionary into memory can't fail");

    let mut user = Dictionary::new();
    user.insert("active".into(), true.into());
    let mut options = Dictionary::new();
    options.insert("arguments".into(), Value::Array(Vec::new()));
    options.insert("environmentVariables".into(), Value::Dictionary(Dictionary::new()));
    options.insert("platformSpecificOptions".into(), Value::Data(empty));
    options.insert("standardIOUsesPseudoterminals".into(), true.into());
    options.insert("startStopped".into(), false.into());
    // A running app is brought to the front as it is, rather than restarted.
    options.insert("terminateExisting".into(), false.into());
    options.insert("user".into(), Value::Dictionary(user));
    if let Some(url) = url {
        let mut payload = Dictionary::new();
        payload.insert("relative".into(), url.into());
        options.insert("payloadURL".into(), Value::Dictionary(payload));
    }

    let mut id = Dictionary::new();
    id.insert("_0".into(), bundle_id.into());
    let mut specifier = Dictionary::new();
    specifier.insert("bundleIdentifier".into(), Value::Dictionary(id));
    let mut request = Dictionary::new();
    request.insert("applicationSpecifier".into(), Value::Dictionary(specifier));
    request.insert("options".into(), Value::Dictionary(options));
    request.insert("standardIOIdentifiers".into(), Value::Dictionary(Dictionary::new()));
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, bundle_id: &str, path: &str, schemes: &[&str]) -> App {
        App {
            name: name.into(),
            bundle_id: bundle_id.into(),
            path: path.into(),
            schemes: schemes.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn apps() -> Vec<App> {
        vec![
            app(
                "Clock",
                "com.apple.mobiletimer",
                "/Applications/MobileTimer.app",
                &["clock-alarm"],
            ),
            app("Maps", "com.apple.Maps", "/Applications/Maps.app", &["maps"]),
            app("Safari", SAFARI, "/Applications/MobileSafari.app", &["x-web-search"]),
        ]
    }

    #[test]
    fn finds_apps_by_bundle_id_or_exact_name() {
        let mut apps = apps();
        let names =
            |apps: &[App], q| find(apps, q).iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&apps, "com.apple.maps"), ["Maps"]);
        assert_eq!(names(&apps, "clock"), ["Clock"]);
        assert!(names(&apps, "Clo").is_empty());
        apps.push(app("Clock", "com.example.clock", "/x/Clock.app", &[]));
        assert_eq!(names(&apps, "Clock").len(), 2, "both apps called Clock");
    }

    #[test]
    fn picks_the_app_for_a_link() {
        let apps = apps();
        let id = |url| for_url(&apps, url).map(|a| a.bundle_id.as_str());
        assert_eq!(id("https://example.com"), Some(SAFARI));
        assert_eq!(id("HTTP://example.com"), Some(SAFARI));
        assert_eq!(id("maps://?q=coffee"), Some("com.apple.Maps"));
        assert_eq!(id("nothing://here"), None);
        assert_eq!(id("no scheme"), None);
    }

    #[test]
    fn matches_processes_to_apps() {
        let user =
            app("Notes", "x", "/private/var/containers/Bundle/Application/ABC/Notes.app", &[]);
        assert!(owns(&user, "file:///var/containers/Bundle/Application/ABC/Notes.app/Notes"));
        assert!(!owns(&user, "file:///var/containers/Bundle/Application/ABC/Notes.appex/Notes"));
        assert!(!owns(&user, "/var/containers/Bundle/Application/ABD/Notes.app/Notes"));
        let spaced = app("My App", "y", "/var/containers/Bundle/Application/D/My App.app", &[]);
        assert!(owns(
            &spaced,
            "file:///private/var/containers/Bundle/Application/D/My%20App.app/My%20App"
        ));
    }

    #[test]
    fn skips_hidden_system_services() {
        let entry = |hidden: bool| {
            let mut d = Dictionary::new();
            d.insert("CFBundleDisplayName".into(), "Settings".into());
            d.insert("CFBundleIdentifier".into(), "com.apple.x".into());
            d.insert("Path".into(), "/Applications/X.app".into());
            if hidden {
                d.insert("SBAppTags".into(), Value::Array(vec!["hidden".into()]));
            }
            Value::Dictionary(d)
        };
        let lookup = HashMap::from([("a".to_owned(), entry(true)), ("b".to_owned(), entry(false))]);
        assert_eq!(parse(lookup).len(), 1);
    }
}
