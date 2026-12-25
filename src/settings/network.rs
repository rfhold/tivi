use std::{
    collections::{BTreeMap, HashMap},
    process::Stdio,
    time::Duration,
};

use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{sleep, timeout},
};
use zbus::{
    Connection, DynamicType, OwnedObjectPath, OwnedVariant, Variant, fdo::DBusProxy,
    names::OwnedUniqueName, wire::DynamicDeserialize,
};

use super::Row;

mod agent;

const MAX_OUTPUT: u64 = 128 * 1024;
const MAX_DEVICE_ROWS: usize = 8;
const MAX_SAVED: usize = 24;
const MAX_NEARBY: usize = 24;
const WIFI: &str = "802-11-wireless";
const WIFI_SECURITY: &str = "802-11-wireless-security";
const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const NM_PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const NM_DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const NM_WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const NM_AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const NM_ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const NM_NETWORK_CONTROL: &str = "org.freedesktop.NetworkManager.network-control";
const NM_MODIFY_OWN: &str = "org.freedesktop.NetworkManager.settings.modify.own";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(25);
const ACTIVATION_POLL: Duration = Duration::from_millis(250);
const MAX_DEVICES: usize = 64;
const MAX_ACCESS_POINTS: usize = 512;
const WIFI_DEVICE: u32 = 2;
const DEVICE_DISCONNECTED: u32 = 30;
const DEVICE_ACTIVATED: u32 = 100;
const INFRASTRUCTURE: u32 = 2;
const AP_PRIVACY: u32 = 0x1;
const AP_KNOWN_FLAGS: u32 = 0xf;
const AP_PSK: u32 = 0x100;
const AP_SAE: u32 = 0x400;
const AP_TKIP_CCMP: u32 = 0xcc;
const AP_CCMP: u32 = 0x88;
const ACTIVE_ACTIVATING: u32 = 1;
const ACTIVE_ACTIVATED: u32 = 2;
const UPDATE_TO_DISK: u32 = 0x1;
const PROFILE_UNSAVED: u32 = 0x1;
const PROFILE_NM_GENERATED: u32 = 0x2;
const PROFILE_VOLATILE: u32 = 0x4;
const PROFILE_EXTERNAL: u32 = 0x8;
const PROFILE_FIELDS: &str = concat!(
    "connection.uuid,connection.type,connection.interface-name,",
    "connection.master,connection.slave-type,connection.secondaries,",
    "802-11-wireless.mode,ipv4.method,ipv6.method",
);

#[derive(Clone, Copy, Default)]
struct Permissions {
    radio: bool,
    scan: bool,
    activate: bool,
}

struct Device {
    name: String,
    kind: String,
    state: String,
    active_uuid: String,
}

impl Device {
    fn wifi_ready(&self) -> bool {
        self.kind == "wifi"
            && matches!(
                self.state.as_str(),
                "disconnected" | "connected" | "connected (externally)"
            )
    }
}

struct Context {
    hardware: String,
    radio: String,
    devices: Vec<Device>,
    permissions: Permissions,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WifiToggle {
    OffToOn,
    OnToOff,
}

impl WifiToggle {
    const ENABLE_ID: &str = "wifi:off-to-on";
    const DISABLE_ID: &str = "wifi:on-to-off";

    fn from_id(id: &str) -> Option<Self> {
        match id {
            Self::ENABLE_ID => Some(Self::OffToOn),
            Self::DISABLE_ID => Some(Self::OnToOff),
            _ => None,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::OffToOn => Self::ENABLE_ID,
            Self::OnToOff => Self::DISABLE_ID,
        }
    }

    fn target(self, context: &Context) -> Result<&'static str, String> {
        let current = context
            .wifi_toggle()
            .ok_or("Wi-Fi radio control is unavailable")?;
        if current != self {
            return Err("Wi-Fi radio state changed; choose the updated action".into());
        }
        Ok(match self {
            Self::OffToOn => "on",
            Self::OnToOff => "off",
        })
    }
}

impl Context {
    fn wifi_toggle(&self) -> Option<WifiToggle> {
        if !self.permissions.radio
            || self.hardware != "enabled"
            || !self.devices.iter().any(|device| device.kind == "wifi")
        {
            return None;
        }
        match self.radio.as_str() {
            "enabled" => Some(WifiToggle::OnToOff),
            "disabled" => Some(WifiToggle::OffToOn),
            _ => None,
        }
    }

    fn wifi_device(&self, binding: &str) -> Option<&Device> {
        if self.hardware != "enabled" || self.radio != "enabled" {
            return None;
        }

        self.devices
            .iter()
            .filter(|device| device.wifi_ready() && (binding.is_empty() || device.name == binding))
            .min_by_key(|device| (device.state == "disconnected", &device.name))
    }
}

struct SavedProfile {
    uuid: String,
    label: String,
}

pub(super) async fn rows() -> Result<Vec<Row>, String> {
    let (context, profiles) = tokio::join!(context(), saved_profiles());
    let context = context?;
    let mut rows = connection_rows(&context);

    match profiles {
        Ok(profiles) if !profiles.is_empty() => {
            let details = if context.permissions.activate && context.wifi_device("").is_some() {
                profile_details(profiles.iter().map(|profile| profile.uuid.as_str()))
                    .await
                    .unwrap_or_default()
            } else {
                BTreeMap::new()
            };

            for profile in profiles {
                let active = profile_active(&context, &profile.uuid);
                let available = details
                    .get(&profile.uuid)
                    .and_then(|binding| context.wifi_device(binding))
                    .is_some();

                rows.push(Row::new(
                    format!("connect:{}", profile.uuid),
                    "Saved Wi-Fi",
                    profile.label,
                    if active {
                        "Connected"
                    } else if available {
                        "Connect"
                    } else {
                        "Unavailable"
                    },
                    available && !active,
                ));
            }
        }
        Ok(_) => rows.push(Row::new(
            "saved",
            "Saved Wi-Fi",
            "No saved networks",
            "",
            false,
        )),
        Err(_) => rows.push(Row::new(
            "saved",
            "Saved Wi-Fi",
            "Saved networks",
            "Unavailable",
            false,
        )),
    }

    let nearby = if context.wifi_device("").is_some() {
        timeout(DISCOVERY_TIMEOUT, async {
            let nm = NetworkManager::connect().await?;
            let (permissions, networks) = tokio::join!(nm.can_join(), nm.nearby());
            Ok::<_, zbus::Error>((permissions.unwrap_or(false), networks?))
        })
        .await
        .ok()
        .and_then(Result::ok)
    } else {
        None
    };
    match nearby {
        Some((can_join, networks)) if !networks.is_empty() => {
            rows.extend(nearby_rows(networks, can_join));
        }
        Some(_) => rows.push(Row::new(
            "nearby",
            "Available networks",
            "No scan results",
            "",
            false,
        )),
        None => rows.push(Row::new(
            "nearby",
            "Available networks",
            "Scan results",
            "Unavailable",
            false,
        )),
    }

    Ok(rows)
}

pub(super) async fn act(id: &str) -> Result<(), String> {
    if let Some(toggle) = WifiToggle::from_id(id) {
        let target = toggle.target(&context().await?)?;
        nmcli("Set Wi-Fi radio", 3, &["radio", "wifi", target]).await?;
        return Ok(());
    }

    match id {
        "scan" => {
            let context = context().await?;
            let device = context
                .wifi_device("")
                .filter(|_| context.permissions.scan)
                .ok_or("Wi-Fi scanning is unavailable")?;
            nmcli(
                "Scan Wi-Fi",
                5,
                &["device", "wifi", "rescan", "ifname", &device.name],
            )
            .await?;
        }
        _ => {
            let uuid = id
                .strip_prefix("connect:")
                .filter(|uuid| valid_uuid(uuid))
                .ok_or("Unknown network action")?;
            let (context, profiles) = tokio::try_join!(context(), saved_profiles())?;
            if !context.permissions.activate
                || !profiles.iter().any(|profile| profile.uuid == uuid)
                || profile_active(&context, uuid)
            {
                return Err("This saved Wi-Fi profile is unavailable".into());
            }
            let details = profile_details(std::iter::once(uuid)).await?;
            let device = details
                .get(uuid)
                .and_then(|binding| context.wifi_device(binding))
                .ok_or("This saved Wi-Fi profile is unavailable")?;
            nmcli(
                "Connect to saved Wi-Fi",
                15,
                &["connection", "up", "uuid", uuid, "ifname", &device.name],
            )
            .await?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Security {
    Open,
    Psk,
    Sae,
    Transition,
}

impl Security {
    fn from_ap(mode: u32, flags: u32, wpa: u32, rsn: u32) -> Option<Self> {
        if mode != INFRASTRUCTURE || flags & !AP_KNOWN_FLAGS != 0 {
            return None;
        }
        if flags & AP_PRIVACY == 0 {
            return (wpa == 0 && rsn == 0).then_some(Self::Open);
        }
        if (wpa != 0 && (wpa & AP_PSK == 0 || wpa & !(AP_PSK | AP_TKIP_CCMP) != 0))
            || rsn & !(AP_PSK | AP_SAE | AP_TKIP_CCMP) != 0
            || rsn & AP_CCMP != AP_CCMP
        {
            return None;
        }
        match rsn & (AP_PSK | AP_SAE) {
            AP_PSK => Some(Self::Psk),
            AP_SAE if wpa == 0 && rsn & AP_TKIP_CCMP == AP_CCMP => Some(Self::Sae),
            keys if keys == AP_PSK | AP_SAE && rsn & AP_TKIP_CCMP == AP_CCMP => {
                Some(Self::Transition)
            }
            _ => None,
        }
    }

    /// What access points of one network have in common. Many offer WPA2 and
    /// WPA3 on most bands but only WPA3 on 6 GHz, with the same password.
    fn shared(one: Option<Self>, other: Option<Self>) -> Option<Self> {
        match (one?, other?) {
            (one, other) if one == other => Some(one),
            (Self::Transition, Self::Psk | Self::Sae)
            | (Self::Psk | Self::Sae, Self::Transition) => Some(Self::Transition),
            _ => None,
        }
    }

    fn id_prefix(self) -> &'static str {
        match self {
            Self::Open => "join:open:",
            Self::Psk => "join:personal:psk:",
            Self::Sae => "join:personal:sae:",
            Self::Transition => "join:personal:transition:",
        }
    }

    fn id(self, ssid_hex: &str) -> String {
        format!("{}{ssid_hex}", self.id_prefix())
    }

    fn credential(self, password: &str) -> Result<Option<(&'static str, &str)>, String> {
        let bytes = password.as_bytes();
        let printable = bytes.iter().all(|byte| matches!(byte, 0x20..=0x7e));
        match self {
            Self::Open if bytes.is_empty() => Ok(None),
            Self::Open => Err("Open Wi-Fi does not use a password".into()),
            Self::Sae if printable && (1..=64).contains(&bytes.len()) => {
                Ok(Some(("sae", password)))
            }
            Self::Sae => Err("Use a Wi-Fi password of 1 to 64 printable ASCII characters".into()),
            Self::Psk | Self::Transition
                if printable && (8..=63).contains(&bytes.len())
                    || bytes.len() == 64 && bytes.iter().all(u8::is_ascii_hexdigit) =>
            {
                Ok(Some(("wpa-psk", password)))
            }
            Self::Psk | Self::Transition => {
                Err("Use 8 to 63 printable ASCII characters or a 64-digit hex key".into())
            }
        }
    }
}

struct AccessPoint {
    device: OwnedObjectPath,
    path: OwnedObjectPath,
    interface: String,
    bssid: [u8; 6],
    security: Option<Security>,
    signal: u8,
    device_connected: bool,
    current: bool,
}

struct Nearby {
    target: AccessPoint,
    security: Option<Security>,
    signal: u8,
    current: bool,
}

impl Nearby {
    fn new(target: AccessPoint) -> Self {
        Self {
            security: target.security,
            signal: target.signal,
            current: target.current,
            target,
        }
    }

    fn merge(&mut self, candidate: AccessPoint) {
        self.signal = self.signal.max(candidate.signal);
        self.current |= candidate.current;
        let kept = self.security;
        self.security = Security::shared(kept, candidate.security);
        if self.security.is_some() && kept != candidate.security {
            // Only one that takes either kind of client stands for them all.
            if candidate.security == self.security {
                self.target = candidate;
            }
            return;
        }
        let preference = |ap: &AccessPoint| (!ap.device_connected, ap.signal);
        if preference(&candidate) > preference(&self.target)
            || preference(&candidate) == preference(&self.target)
                && (candidate.device.as_str(), candidate.path.as_str())
                    < (self.target.device.as_str(), self.target.path.as_str())
        {
            self.target = candidate;
        }
    }
}

fn nearby_rows(networks: BTreeMap<Vec<u8>, Nearby>, can_join: bool) -> Vec<Row> {
    let mut networks: Vec<_> = networks.into_iter().collect();
    networks.sort_unstable_by(|a, b| b.1.signal.cmp(&a.1.signal).then(a.0.cmp(&b.0)));
    networks
        .into_iter()
        .take(MAX_NEARBY)
        .map(|(ssid, network)| {
            let hex = encode_ssid(&ssid);
            let id = network
                .security
                .map_or_else(|| format!("nearby:{hex}"), |security| security.id(&hex));
            let status = match (network.current, network.security, can_join) {
                (true, _, _) => "Connected",
                (_, None, _) => "Unsupported security",
                (_, _, false) => "Setup unavailable",
                (_, Some(Security::Open), true) => "Open · Set up",
                (_, Some(_), true) => "Personal · Set up",
            };
            Row::new(
                id,
                "Available networks",
                display_label(&String::from_utf8_lossy(&ssid), "Unnamed network"),
                format!("{}% · {status}", network.signal),
                can_join && network.security.is_some() && !network.current,
            )
        })
        .collect()
}

struct Selection {
    ssid: Vec<u8>,
    security: Security,
}

impl Selection {
    fn parse(id: &str) -> Option<Self> {
        let (security, hex) = [
            Security::Open,
            Security::Psk,
            Security::Sae,
            Security::Transition,
        ]
        .into_iter()
        .find_map(|security| Some((security, id.strip_prefix(security.id_prefix())?)))?;
        if !(2..=64).contains(&hex.len())
            || hex.len() % 2 != 0
            || !hex
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return None;
        }
        let ssid: Vec<_> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<_, _>>()
            .ok()?;
        visible_ssid(&ssid).then_some(Self { ssid, security })
    }

    fn target(&self, mut networks: BTreeMap<Vec<u8>, Nearby>) -> Result<AccessPoint, String> {
        networks
            .remove(&self.ssid)
            .filter(|network| network.security == Some(self.security) && !network.current)
            .map(|network| network.target)
            .ok_or_else(|| {
                "Wi-Fi network changed or is no longer available; choose it again".into()
            })
    }
}

fn visible_ssid(ssid: &[u8]) -> bool {
    (1..=32).contains(&ssid.len()) && ssid.iter().any(|&byte| byte != 0)
}

fn encode_ssid(ssid: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    ssid.iter()
        .flat_map(|byte| {
            [
                HEX[(byte >> 4) as usize] as char,
                HEX[(byte & 0xf) as usize] as char,
            ]
        })
        .collect()
}

type Properties = HashMap<String, OwnedVariant>;
type Settings<'a> = HashMap<&'static str, HashMap<&'static str, Variant<'a>>>;
type ReadSettings = HashMap<String, Properties>;

const PSK_NOT_SAVED: u32 = 2;

struct NetworkManager {
    connection: Connection,
    owner: OwnedUniqueName,
}

impl NetworkManager {
    async fn connect() -> zbus::Result<Self> {
        let connection = Connection::system().await?;
        let bus = DBusProxy::new(&connection).await?;
        let owner = bus.get_name_owner(NM.try_into()?).await?;
        if bus.get_connection_unix_user(owner.as_ref().into()).await? != 0 {
            return Err(invalid_nm_state());
        }
        Ok(Self { connection, owner })
    }

    async fn call<B, R>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> zbus::Result<R>
    where
        B: serde::Serialize + DynamicType,
        R: for<'de> DynamicDeserialize<'de>,
    {
        let reply = self
            .connection
            .call_method(
                Some(self.owner.as_str()),
                path,
                Some(interface),
                method,
                body,
            )
            .await?;
        if reply.header().sender() != Some(&self.owner.as_ref()) {
            return Err(invalid_nm_state());
        }
        reply.body().deserialize()
    }

    async fn properties(&self, path: &str, interface: &str) -> zbus::Result<Properties> {
        self.call(path, NM_PROPERTIES, "GetAll", &(interface,))
            .await
    }

    async fn can_join(&self) -> zbus::Result<bool> {
        let grants: HashMap<String, String> = self.call(NM_PATH, NM, "GetPermissions", &()).await?;
        Ok(can_join(&grants))
    }

    async fn is_persistent_profile(&self, uuid: &str) -> zbus::Result<bool> {
        let profile: OwnedObjectPath = self
            .call(
                NM_SETTINGS_PATH,
                NM_SETTINGS,
                "GetConnectionByUuid",
                &(uuid,),
            )
            .await?;
        self.profile_is_persistent(&profile).await
    }

    async fn profile_is_persistent(&self, profile: &OwnedObjectPath) -> zbus::Result<bool> {
        let mut details = self.properties(profile.as_str(), NM_PROFILE).await?;
        let filename: String = property(&mut details, "Filename")?;
        Ok(persistent_profile(
            &filename,
            property(&mut details, "Unsaved")?,
            property(&mut details, "Flags")?,
        ))
    }

    async fn has_saved_network(&self, selection: &Selection, uid: u32) -> zbus::Result<bool> {
        let profiles: Vec<OwnedObjectPath> = self
            .call(NM_SETTINGS_PATH, NM_SETTINGS, "ListConnections", &())
            .await?;
        for profile in profiles {
            if !self.profile_is_persistent(&profile).await? {
                continue;
            }
            // NetworkManager excludes secrets from GetSettings.
            let settings: ReadSettings = match self
                .call(profile.as_str(), NM_PROFILE, "GetSettings", &())
                .await
            {
                Ok(settings) => settings,
                Err(error) if is_profile_acl_denial(&error, self.owner.as_str(), uid) => continue,
                Err(error) => return Err(error),
            };
            if saved_network_matches(&settings, selection) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn supports_trial_backend(&self, target: &AccessPoint) -> zbus::Result<bool> {
        const SUPPLICANT: &str = "fi.w1.wpa_supplicant1";
        const SUPPLICANT_PATH: &str = "/fi/w1/wpa_supplicant1";
        let bus = DBusProxy::new(&self.connection).await?;
        if bus.name_has_owner("net.connman.iwd".try_into()?).await? {
            return Ok(false);
        }
        let owner = bus.get_name_owner(SUPPLICANT.try_into()?).await?;
        if bus.get_connection_unix_user(owner.as_ref().into()).await? != 0 {
            return Ok(false);
        }
        let reply = self
            .connection
            .call_method(
                Some(owner.as_str()),
                SUPPLICANT_PATH,
                Some(SUPPLICANT),
                "GetInterface",
                &(&target.interface,),
            )
            .await?;
        if reply.header().sender() != Some(&owner.as_ref()) {
            return Err(invalid_nm_state());
        }
        let path: OwnedObjectPath = reply.body().deserialize()?;
        Ok(is_supplicant_interface(path.as_str()))
    }

    async fn exact_ap(
        &self,
        target: &AccessPoint,
        selection: &Selection,
        active: Option<&OwnedObjectPath>,
    ) -> zbus::Result<bool> {
        let mut device = self.properties(target.device.as_str(), NM_DEVICE).await?;
        if property::<u32>(&mut device, "DeviceType")? != WIFI_DEVICE
            || !property::<bool>(&mut device, "Managed")?
            || property::<String>(&mut device, "Interface")? != target.interface
        {
            return Ok(false);
        }
        if let Some(active) = active {
            if property::<u32>(&mut device, "State")? != DEVICE_ACTIVATED
                || property::<OwnedObjectPath>(&mut device, "ActiveConnection")? != *active
            {
                return Ok(false);
            }
            let mut wireless = self.properties(target.device.as_str(), NM_WIRELESS).await?;
            if property::<OwnedObjectPath>(&mut wireless, "ActiveAccessPoint")? != target.path {
                return Ok(false);
            }
        }
        let mut ap = self.properties(target.path.as_str(), NM_AP).await?;
        Ok(property::<Vec<u8>>(&mut ap, "Ssid")? == selection.ssid
            && parse_bssid(&property::<String>(&mut ap, "HwAddress")?) == Some(target.bssid)
            && Security::from_ap(
                property(&mut ap, "Mode")?,
                property(&mut ap, "Flags")?,
                property(&mut ap, "WpaFlags")?,
                property(&mut ap, "RsnFlags")?,
            ) == Some(selection.security))
    }

    async fn caller_uid(&self) -> zbus::Result<u32> {
        let caller = self.connection.unique_name().ok_or_else(invalid_nm_state)?;
        Ok(DBusProxy::new(&self.connection)
            .await?
            .get_connection_unix_user(caller.as_ref().into())
            .await?)
    }

    async fn nearby(&self) -> zbus::Result<BTreeMap<Vec<u8>, Nearby>> {
        let mut networks = BTreeMap::<_, Nearby>::new();
        let mut radios = self.properties(NM_PATH, NM).await?;
        if !property::<bool>(&mut radios, "WirelessEnabled")?
            || !property::<bool>(&mut radios, "WirelessHardwareEnabled")?
        {
            return Ok(networks);
        }
        let devices: Vec<OwnedObjectPath> = self.call(NM_PATH, NM, "GetDevices", &()).await?;
        if devices.len() > MAX_DEVICES {
            return Err(invalid_nm_state());
        }
        let mut count = 0;
        for device in devices {
            let mut details = self.properties(device.as_str(), NM_DEVICE).await?;
            if property::<u32>(&mut details, "DeviceType")? != WIFI_DEVICE
                || !property::<bool>(&mut details, "Managed")?
            {
                continue;
            }
            let state = property::<u32>(&mut details, "State")?;
            let interface: String = property(&mut details, "Interface")?;
            if !matches!(state, DEVICE_DISCONNECTED | DEVICE_ACTIVATED)
                || !valid_interface(&interface)
            {
                continue;
            }
            let mut radio = self.properties(device.as_str(), NM_WIRELESS).await?;
            if !matches!(property::<u32>(&mut radio, "Mode")?, 0 | INFRASTRUCTURE) {
                continue;
            }
            let current: OwnedObjectPath = property(&mut radio, "ActiveAccessPoint")?;
            let aps: Vec<OwnedObjectPath> = self
                .call(device.as_str(), NM_WIRELESS, "GetAccessPoints", &())
                .await?;
            count += aps.len();
            if count > MAX_ACCESS_POINTS {
                return Err(invalid_nm_state());
            }
            for ap in aps {
                let mut info = self.properties(ap.as_str(), NM_AP).await?;
                let ssid: Vec<u8> = property(&mut info, "Ssid")?;
                if !visible_ssid(&ssid) {
                    continue;
                }
                let security = Security::from_ap(
                    property(&mut info, "Mode")?,
                    property(&mut info, "Flags")?,
                    property(&mut info, "WpaFlags")?,
                    property(&mut info, "RsnFlags")?,
                );
                let signal = property::<u8>(&mut info, "Strength")?.min(100);
                let hw_address: String = property(&mut info, "HwAddress")?;
                let Some(bssid) = parse_bssid(&hw_address) else {
                    continue;
                };
                let candidate = AccessPoint {
                    device: device.clone(),
                    interface: interface.clone(),
                    bssid,
                    current: ap == current && state == DEVICE_ACTIVATED,
                    path: ap,
                    security,
                    signal,
                    device_connected: state == DEVICE_ACTIVATED,
                };
                match networks.entry(ssid) {
                    std::collections::btree_map::Entry::Occupied(mut entry) => {
                        entry.get_mut().merge(candidate)
                    }
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(Nearby::new(candidate));
                    }
                }
            }
        }
        Ok(networks)
    }
}

fn is_profile_acl_denial(error: &zbus::Error, owner: &str, uid: u32) -> bool {
    // GetSettings also uses PermissionDenied when NM cannot resolve the caller's UID.
    let zbus::Error::MethodError(name, Some(detail), reply) = error else {
        return false;
    };
    name.as_str() == "org.freedesktop.NetworkManager.Settings.PermissionDenied"
        && reply
            .header()
            .sender()
            .is_some_and(|sender| sender.as_str() == owner)
        && detail == &format!("uid {uid} has no permission to perform this operation")
}

fn is_supplicant_interface(path: &str) -> bool {
    path.strip_prefix("/fi/w1/wpa_supplicant1/Interfaces/")
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

fn parse_bssid(address: &str) -> Option<[u8; 6]> {
    if address.len() != 17 || !address.is_ascii() {
        return None;
    }
    let mut bssid = [0; 6];
    for (index, field) in address.split(':').enumerate() {
        if field.len() != 2 {
            return None;
        }
        *bssid.get_mut(index)? = u8::from_str_radix(field, 16).ok()?;
        if !field.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
    }
    (bssid != [0; 6] && bssid[0] & 1 == 0).then_some(bssid)
}

fn setting<'a, T>(settings: &'a ReadSettings, group: &str, key: &str) -> Option<T>
where
    T: TryFrom<&'a Variant<'static>>,
{
    T::try_from(&**settings.get(group)?.get(key)?).ok()
}

fn array_setting<T>(settings: &ReadSettings, group: &str, key: &str) -> Option<Vec<T>>
where
    Vec<T>: TryFrom<OwnedVariant>,
{
    settings
        .get(group)?
        .get(key)?
        .try_clone()
        .ok()?
        .try_into()
        .ok()
}

fn saved_network_matches(settings: &ReadSettings, selection: &Selection) -> bool {
    if setting::<&str>(settings, "connection", "type") != Some(WIFI)
        || array_setting::<u8>(settings, WIFI, "ssid").as_deref() != Some(&selection.ssid)
    {
        return false;
    }
    match selection.security {
        Security::Open => !settings.contains_key(WIFI_SECURITY),
        Security::Psk => setting::<&str>(settings, WIFI_SECURITY, "key-mgmt") == Some("wpa-psk"),
        Security::Sae => setting::<&str>(settings, WIFI_SECURITY, "key-mgmt") == Some("sae"),
        Security::Transition => matches!(
            setting::<&str>(settings, WIFI_SECURITY, "key-mgmt"),
            Some("wpa-psk" | "sae")
        ),
    }
}

fn invalid_nm_state() -> zbus::Error {
    zbus::Error::Failure("Invalid NetworkManager state".into())
}

fn property<T: TryFrom<OwnedVariant>>(properties: &mut Properties, name: &str) -> zbus::Result<T> {
    properties
        .remove(name)
        .and_then(|value| T::try_from(value).ok())
        .ok_or_else(invalid_nm_state)
}

fn can_join(grants: &HashMap<String, String>) -> bool {
    [NM_NETWORK_CONTROL, NM_MODIFY_OWN]
        .into_iter()
        .all(|name| grants.get(name).is_some_and(|value| value == "yes"))
}

fn local_username(passwd: &str, uid: u32) -> Option<&str> {
    let mut matches = passwd.lines().filter_map(|entry| {
        let mut fields = entry.split(':');
        let name = fields.next()?;
        let entry_uid = fields.nth(1)?.parse::<u32>().ok()?;
        (uid == entry_uid).then_some(name)
    });
    let name = matches.next()?;
    (matches.next().is_none()
        && !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
    .then_some(name)
}

enum Profile<'a> {
    Trial(Option<&'static str>),
    Saved(Option<(&'static str, &'a str)>),
}

fn new_settings<'a>(
    uuid: &'a str,
    username: &str,
    ssid: &'a [u8],
    target: &'a AccessPoint,
    profile: Profile<'a>,
) -> Settings<'a> {
    let (autoconnect, key_management, password) = match profile {
        Profile::Trial(method) => (false, method, None),
        Profile::Saved(credential) => (
            true,
            credential.map(|(method, _)| method),
            credential.map(|(_, password)| password),
        ),
    };
    let connection = HashMap::from([
        (
            "id",
            Variant::from(display_label(
                &String::from_utf8_lossy(ssid),
                "Wi-Fi network",
            )),
        ),
        ("uuid", Variant::from(uuid)),
        ("type", Variant::from(WIFI)),
        ("interface-name", Variant::from(target.interface.as_str())),
        ("autoconnect", Variant::from(autoconnect)),
        (
            "permissions",
            Variant::from(vec![format!("user:{username}:")]),
        ),
    ]);
    let mut wireless = HashMap::from([
        ("mode", Variant::from("infrastructure")),
        ("ssid", Variant::from(ssid)),
    ]);
    if !autoconnect {
        wireless.insert("bssid", Variant::from(target.bssid.as_slice()));
    }
    let mut settings = HashMap::from([
        ("connection", connection),
        (WIFI, wireless),
        ("ipv4", HashMap::from([("method", Variant::from("auto"))])),
        ("ipv6", HashMap::from([("method", Variant::from("auto"))])),
    ]);
    if let Some(method) = key_management {
        let mut security = HashMap::from([
            ("key-mgmt", Variant::from(method)),
            ("proto", Variant::from(vec!["rsn"])),
            (
                "psk-flags",
                Variant::from(if autoconnect { 0 } else { PSK_NOT_SAVED }),
            ),
            ("wps-method", Variant::from(1u32)),
        ]);
        if let Some(password) = password {
            security.insert("psk", Variant::from(password));
        }
        if method == "sae" {
            security.insert("pmf", Variant::from(3i32));
        }
        settings.insert(WIFI_SECURITY, security);
    }
    settings
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JoinError {
    Trial(String),
    SaveUncertain(String),
    Saved(String),
}

impl From<&str> for JoinError {
    fn from(message: &str) -> Self {
        Self::Trial(message.into())
    }
}

pub(super) async fn join(id: &str, password: &str) -> Result<(), JoinError> {
    let selection = Selection::parse(id).ok_or("Unknown Wi-Fi setup selection")?;
    let credential = selection
        .security
        .credential(password)
        .map_err(JoinError::Trial)?;
    let nm = timeout(REQUEST_TIMEOUT, NetworkManager::connect())
        .await
        .map_err(|_| "Connecting to NetworkManager timed out")?
        .map_err(|_| "NetworkManager is unavailable")?;
    let result = join_on_bus(&nm, &selection, credential).await;
    // NetworkManager deactivates the client-bound trial and deletes its volatile
    // profile even if the trial method did not return the newly created paths.
    let _ = timeout(REQUEST_TIMEOUT, nm.connection.close()).await;
    result
}

async fn join_on_bus(
    nm: &NetworkManager,
    selection: &Selection,
    credential: Option<(&'static str, &str)>,
) -> Result<(), JoinError> {
    verify_join_permission(nm).await?;
    let uid = timeout(REQUEST_TIMEOUT, nm.caller_uid())
        .await
        .map_err(|_| "Checking the Wi-Fi setup account timed out")?
        .map_err(|_| "Could not identify the Wi-Fi setup account")?;
    let passwd = std::fs::read_to_string("/etc/passwd")
        .map_err(|_| "Could not identify the local Wi-Fi setup account")?;
    let username =
        local_username(&passwd, uid).ok_or("Could not identify the local Wi-Fi setup account")?;
    let uuid = std::fs::read_to_string("/proc/sys/kernel/random/uuid")
        .map_err(|_| "Could not create a Wi-Fi profile ID")?;
    let uuid = uuid.trim();
    if !valid_uuid(uuid) {
        return Err("Could not create a Wi-Fi profile ID".into());
    }
    if timeout(DISCOVERY_TIMEOUT, nm.has_saved_network(selection, uid))
        .await
        .map_err(|_| "Checking saved Wi-Fi networks timed out")?
        .map_err(|_| "Could not check saved Wi-Fi networks")?
    {
        return Err(JoinError::Saved(
            "This network already has a profile; use Saved Wi-Fi".into(),
        ));
    }
    let target = live_target(nm, selection).await.map_err(JoinError::Trial)?;
    if !matches!(
        timeout(REQUEST_TIMEOUT, nm.supports_trial_backend(&target)).await,
        Ok(Ok(true))
    ) {
        return Err("Wi-Fi setup requires an active wpa_supplicant interface".into());
    }
    let transaction = run_join(nm, selection, &target, uuid, username, credential);
    match credential {
        None => transaction.await,
        Some((method, password)) => {
            let agent = agent::SecretAgent::new(nm, uuid, selection, &target, method, password);
            let stream = timeout(REQUEST_TIMEOUT, agent.listen())
                .await
                .map_err(|_| "Preparing the Wi-Fi secret agent timed out")?
                .map_err(|_| "Could not prepare the Wi-Fi secret agent")?;
            tokio::select! {
                result = async {
                    timeout(REQUEST_TIMEOUT, agent.register())
                        .await
                        .map_err(|_| "Registering the Wi-Fi secret agent timed out")?
                        .map_err(|_| "Could not register the Wi-Fi secret agent")?;
                    transaction.await
                } => result,
                () = agent.serve(stream) => unreachable!("the Wi-Fi secret agent runs until dropped"),
            }
        }
    }
}

async fn verify_join_permission(nm: &NetworkManager) -> Result<(), JoinError> {
    match timeout(REQUEST_TIMEOUT, nm.can_join()).await {
        Ok(Ok(true)) => Ok(()),
        _ => Err("NetworkManager has not granted Wi-Fi setup permission".into()),
    }
}

async fn run_join(
    nm: &NetworkManager,
    selection: &Selection,
    target: &AccessPoint,
    uuid: &str,
    username: &str,
    credential: Option<(&'static str, &str)>,
) -> Result<(), JoinError> {
    let trial = async {
        let refreshed = live_target(nm, selection).await.map_err(JoinError::Trial)?;
        if refreshed.device != target.device
            || refreshed.path != target.path
            || refreshed.interface != target.interface
            || refreshed.bssid != target.bssid
        {
            return Err("Wi-Fi network changed; choose it again".into());
        }
        if !matches!(
            timeout(REQUEST_TIMEOUT, nm.supports_trial_backend(target)).await,
            Ok(Ok(true))
        ) {
            return Err("Wi-Fi setup requires an active wpa_supplicant interface".into());
        }
        verify_join_permission(nm).await?;
        let settings = new_settings(
            uuid,
            username,
            &selection.ssid,
            target,
            Profile::Trial(credential.map(|(method, _)| method)),
        );
        let (profile, active, _): (OwnedObjectPath, OwnedObjectPath, Properties) = timeout(
            REQUEST_TIMEOUT,
            nm.call(
                NM_PATH,
                NM,
                "AddAndActivateConnection2",
                &(settings, &target.device, &target.path, trial_options()),
            ),
        )
        .await
        .map_err(|_| "Starting the Wi-Fi trial timed out")?
        .map_err(|_| "NetworkManager could not start the Wi-Fi trial")?;
        wait_for_activation(nm, &active, &profile, target, selection, uuid)
            .await
            .map_err(JoinError::Trial)?;
        Ok((profile, active))
    };
    finish_join(
        trial,
        async |(profile, active)| {
            verify_join_permission(nm).await?;
            if !matches!(timeout(REQUEST_TIMEOUT, nm.exact_ap(target, selection, Some(active))).await, Ok(Ok(true))) {
                return Err("Wi-Fi network changed before it could be saved".into());
            }
            let settings = new_settings(
                uuid, username, &selection.ssid, target, Profile::Saved(credential),
            );
            let saved = timeout(
                REQUEST_TIMEOUT,
                nm.call::<_, Properties>(
                    profile.as_str(),
                    NM_PROFILE,
                    "Update2",
                    &(settings, UPDATE_TO_DISK, Properties::new()),
                ),
            )
            .await;
            if matches!(saved, Ok(Ok(_)))
                && matches!(timeout(REQUEST_TIMEOUT, nm.profile_is_persistent(profile)).await, Ok(Ok(true)))
            {
                Ok(())
            } else {
                Err(JoinError::SaveUncertain(
                    "Could not confirm the Wi-Fi profile was saved; check Saved Wi-Fi before retrying".into(),
                ))
            }
        },
        async |(profile, trial_active)| {
            if !matches!(timeout(REQUEST_TIMEOUT, nm.can_join()).await, Ok(Ok(true))) {
                return Err("NetworkManager has not granted reconnect permission".into());
            }
            if !matches!(timeout(REQUEST_TIMEOUT, nm.exact_ap(target, selection, None)).await, Ok(Ok(true))) {
                return Err("The selected Wi-Fi access point is no longer available".into());
            }
            let active: OwnedObjectPath = timeout(
                REQUEST_TIMEOUT,
                nm.call(NM_PATH, NM, "ActivateConnection", &(&profile, &target.device, &target.path)),
            )
            .await
            .map_err(|_| "Reconnecting timed out")?
            .map_err(|_| "NetworkManager could not reconnect")?;
            if active == trial_active {
                return Err("Could not confirm a new Wi-Fi activation".into());
            }
            wait_for_activation(nm, &active, &profile, target, selection, uuid).await
        },
    )
    .await
}

async fn live_target(nm: &NetworkManager, selection: &Selection) -> Result<AccessPoint, String> {
    let networks = timeout(DISCOVERY_TIMEOUT, nm.nearby())
        .await
        .map_err(|_| "Checking nearby Wi-Fi timed out")?
        .map_err(|_| "Could not check nearby Wi-Fi")?;
    selection.target(networks)
}

fn trial_options() -> HashMap<&'static str, Variant<'static>> {
    HashMap::from([
        ("persist", Variant::from("volatile")),
        ("bind-activation", Variant::from("dbus-client")),
    ])
}

async fn finish_join<T>(
    trial: impl std::future::Future<Output = Result<T, JoinError>>,
    persist: impl AsyncFnOnce(&T) -> Result<(), JoinError>,
    handoff: impl AsyncFnOnce(T) -> Result<(), String>,
) -> Result<(), JoinError> {
    let activation = trial.await?;
    persist(&activation).await?;
    handoff(activation).await.map_err(|error| {
        JoinError::Saved(format!(
            "Wi-Fi profile saved, but reconnect was not confirmed: {error}"
        ))
    })
}

async fn wait_for_activation(
    nm: &NetworkManager,
    active: &OwnedObjectPath,
    profile: &OwnedObjectPath,
    target: &AccessPoint,
    selection: &Selection,
    uuid: &str,
) -> Result<(), String> {
    timeout(ACTIVATION_TIMEOUT, async {
        loop {
            let mut properties =
                timeout(REQUEST_TIMEOUT, nm.properties(active.as_str(), NM_ACTIVE))
                    .await
                    .map_err(|_| "Checking Wi-Fi activation timed out")?
                    .map_err(|_| "Wi-Fi activation did not complete")?;
            match active_state(&mut properties, profile, target, uuid) {
                Ok(ACTIVE_ACTIVATED) => {
                    if matches!(
                        timeout(
                            REQUEST_TIMEOUT,
                            nm.exact_ap(target, selection, Some(active))
                        )
                        .await,
                        Ok(Ok(true))
                    ) {
                        return Ok(());
                    }
                    return Err("Could not verify the selected Wi-Fi access point".into());
                }
                Ok(ACTIVE_ACTIVATING) => sleep(ACTIVATION_POLL).await,
                _ => {
                    return Err(
                        "Wi-Fi activation did not complete; check the password or signal".into(),
                    );
                }
            }
        }
    })
    .await
    .map_err(|_| "Wi-Fi activation timed out; check the password or signal")?
}

fn active_state(
    properties: &mut Properties,
    profile: &OwnedObjectPath,
    target: &AccessPoint,
    uuid: &str,
) -> zbus::Result<u32> {
    if property::<String>(properties, "Type")? != WIFI
        || property::<String>(properties, "Uuid")? != uuid
        || property::<OwnedObjectPath>(properties, "Connection")? != *profile
        || property::<OwnedObjectPath>(properties, "SpecificObject")? != target.path
        || property::<Vec<OwnedObjectPath>>(properties, "Devices")?.as_slice()
            != std::slice::from_ref(&target.device)
    {
        return Err(invalid_nm_state());
    }
    property(properties, "State")
}

fn connection_rows(context: &Context) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut ethernet: Vec<_> = context
        .devices
        .iter()
        .filter(|device| device.kind == "ethernet")
        .collect();
    ethernet.sort_by_key(|device| (!device.state.starts_with("connected"), &device.name));
    for device in ethernet.into_iter().take(MAX_DEVICE_ROWS) {
        rows.push(Row::new(
            format!("ethernet:{}", device.name),
            "Connection",
            format!("Ethernet · {}", device.name),
            display_label(&device.state, "Unavailable"),
            false,
        ));
    }
    if rows.is_empty() {
        rows.push(Row::new(
            "ethernet",
            "Connection",
            "Ethernet",
            "Unavailable",
            false,
        ));
    }

    let wifi = match (context.hardware.as_str(), context.radio.as_str()) {
        ("disabled", _) => "Hardware blocked",
        ("enabled", "enabled") if context.devices.iter().any(|device| device.kind == "wifi") => {
            "On"
        }
        ("enabled", "disabled") if context.devices.iter().any(|device| device.kind == "wifi") => {
            "Off"
        }
        _ => "Unavailable",
    };
    let toggle = context.wifi_toggle();
    rows.push(Row::new(
        toggle.map_or("wifi", WifiToggle::id),
        "Connection",
        "Wi-Fi",
        wifi,
        toggle.is_some(),
    ));
    if context.hardware == "enabled" && context.radio == "enabled" {
        for device in context
            .devices
            .iter()
            .filter(|device| device.kind == "wifi")
            .take(MAX_DEVICE_ROWS)
        {
            rows.push(Row::new(
                format!("wireless:{}", device.name),
                "Connection",
                format!("Wi-Fi · {}", device.name),
                display_label(&device.state, "Unavailable"),
                false,
            ));
        }
    }

    let can_scan = context.permissions.scan && context.wifi_device("").is_some();
    rows.push(Row::new(
        "scan",
        "Connection",
        "Scan for networks",
        if can_scan { "" } else { "Unavailable" },
        can_scan,
    ));
    rows
}

fn profile_active(context: &Context, uuid: &str) -> bool {
    context.devices.iter().any(|device| {
        device.kind == "wifi"
            && matches!(
                device.state.as_str(),
                "connected" | "connected (externally)"
            )
            && device.active_uuid == uuid
    })
}

async fn context() -> Result<Context, String> {
    let (radio, devices, permissions) = tokio::join!(
        nmcli(
            "Read Wi-Fi radio",
            3,
            &["--fields", "WIFI-HW,WIFI", "radio"]
        ),
        nmcli(
            "Read network devices",
            3,
            &["--fields", "DEVICE,TYPE,STATE,CON-UUID", "device", "status"],
        ),
        nmcli("Check network permissions", 3, &["general", "permissions"]),
    );
    let radio = radio?;
    let (hardware, radio) = parse_radio(&radio)?;
    Ok(Context {
        hardware,
        radio,
        devices: parse_devices(&devices?),
        permissions: permissions
            .map(|text| parse_permissions(&text))
            .unwrap_or_default(),
    })
}

async fn saved_profiles() -> Result<Vec<SavedProfile>, String> {
    let output = nmcli(
        "Read saved Wi-Fi profiles",
        3,
        &["--fields", "UUID,TYPE,FILENAME,NAME", "connection", "show"],
    )
    .await?;
    let candidates = parse_saved(&output);
    if candidates.is_empty() {
        return Ok(candidates);
    }
    timeout(DISCOVERY_TIMEOUT, async {
        let nm = NetworkManager::connect().await?;
        let mut profiles = Vec::new();
        for profile in candidates {
            if nm
                .is_persistent_profile(&profile.uuid)
                .await
                .unwrap_or(false)
            {
                profiles.push(profile);
            }
        }
        Ok::<_, zbus::Error>(profiles)
    })
    .await
    .map_err(|_| "Checking saved Wi-Fi profiles timed out")?
    .map_err(|_| "Could not verify saved Wi-Fi profiles".into())
}

async fn profile_details<'a>(
    uuids: impl Iterator<Item = &'a str>,
) -> Result<BTreeMap<String, String>, String> {
    let mut args = vec!["--fields", PROFILE_FIELDS, "connection", "show"];
    for uuid in uuids {
        if !valid_uuid(uuid) {
            return Err("Invalid saved Wi-Fi profile ID".into());
        }
        args.extend(["uuid", uuid]);
    }
    let output = nmcli("Verify saved Wi-Fi profiles", 3, &args).await?;
    Ok(parse_profile_details(&output))
}

async fn nmcli(operation: &str, seconds: u64, args: &[&str]) -> Result<String, String> {
    timeout(Duration::from_secs(seconds + 1), async {
        let mut child = Command::new("/usr/bin/nmcli")
            .args(["--terse", "--colors", "no", "--escape", "yes", "--wait"])
            .arg(seconds.to_string())
            .args(args)
            .env("LC_ALL", "C.UTF-8")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| format!("{operation}: could not start NetworkManager CLI"))?;
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(|| format!("{operation}: no output stream"))?
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| format!("{operation}: could not read output"))?;
        if output.len() as u64 > MAX_OUTPUT {
            return Err(format!("{operation}: output limit exceeded"));
        }
        let status = child
            .wait()
            .await
            .map_err(|_| format!("{operation}: could not wait for NetworkManager CLI"))?;
        if !status.success() {
            return Err(format!("{operation} failed ({status})"));
        }
        Ok(String::from_utf8_lossy(&output).into_owned())
    })
    .await
    .map_err(|_| format!("{operation} timed out"))?
}

fn fields<const N: usize>(line: &str) -> Option<[String; N]> {
    let mut parts = Vec::with_capacity(N);
    let mut value = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ':' => {
                parts.push(std::mem::take(&mut value));
                if parts.len() >= N {
                    return None;
                }
            }
            '\\' => match chars.next()? {
                c @ (':' | '\\') => value.push(c),
                _ => return None,
            },
            c => value.push(c),
        }
    }
    parts.push(value);
    parts.try_into().ok()
}

fn parse_radio(text: &str) -> Result<(String, String), String> {
    let [hardware, radio] = fields::<2>(text.trim_end_matches('\n'))
        .filter(|[hw, sw]| {
            matches!(hw.as_str(), "enabled" | "disabled" | "missing" | "unknown")
                && matches!(sw.as_str(), "enabled" | "disabled" | "unknown")
        })
        .ok_or("NetworkManager reported an invalid Wi-Fi radio state")?;
    Ok((hardware, radio))
}

fn parse_permissions(text: &str) -> Permissions {
    let mut permissions = Permissions::default();
    for [name, value] in text.lines().filter_map(fields::<2>) {
        let target = match name.as_str() {
            "org.freedesktop.NetworkManager.enable-disable-wifi" => &mut permissions.radio,
            "org.freedesktop.NetworkManager.wifi.scan" => &mut permissions.scan,
            "org.freedesktop.NetworkManager.network-control" => &mut permissions.activate,
            _ => continue,
        };
        *target = value == "yes";
    }
    permissions
}

fn parse_devices(text: &str) -> Vec<Device> {
    let mut devices = BTreeMap::new();
    for [name, kind, state, active_uuid] in text.lines().filter_map(fields::<4>) {
        if !matches!(kind.as_str(), "wifi" | "ethernet") || !valid_interface(&name) {
            continue;
        }
        devices.entry(name.clone()).or_insert(Device {
            name,
            kind,
            state,
            active_uuid,
        });
    }
    devices.into_values().collect()
}

fn parse_saved(text: &str) -> Vec<SavedProfile> {
    let mut profiles = BTreeMap::new();
    for [uuid, kind, file, label] in text.lines().filter_map(fields::<4>) {
        if kind != WIFI || !persistent_profile_file(&file) || !valid_uuid(&uuid) {
            continue;
        }
        profiles.entry(uuid.clone()).or_insert(SavedProfile {
            uuid,
            label: display_label(&label, "Saved Wi-Fi network"),
        });
    }
    let mut profiles: Vec<_> = profiles.into_values().take(MAX_SAVED).collect();
    profiles.sort_by(|a, b| a.label.cmp(&b.label).then(a.uuid.cmp(&b.uuid)));
    profiles
}

fn persistent_profile_file(filename: &str) -> bool {
    let path = std::path::Path::new(filename);
    path.is_absolute() && !path.starts_with("/run") && !path.starts_with("/var/run")
}

fn persistent_profile(filename: &str, unsaved: bool, flags: u32) -> bool {
    !unsaved
        && flags & (PROFILE_UNSAVED | PROFILE_NM_GENERATED | PROFILE_VOLATILE | PROFILE_EXTERNAL)
            == 0
        && persistent_profile_file(filename)
}

fn parse_profile_details(text: &str) -> BTreeMap<String, String> {
    let allowed_ip = |method| {
        matches!(
            method,
            "auto" | "manual" | "link-local" | "disabled" | "ignore" | "dhcp"
        )
    };
    text.split("\n\n")
        .filter_map(|entry| {
            let mut properties = BTreeMap::new();
            for (key, value) in entry.lines().filter_map(|line| line.split_once(':')) {
                if properties.insert(key, value).is_some() {
                    return None;
                }
            }
            let uuid = *properties.get("connection.uuid")?;
            let binding = *properties.get("connection.interface-name")?;
            (valid_uuid(uuid)
                && properties.get("connection.type") == Some(&WIFI)
                && (binding.is_empty() || valid_interface(binding))
                && properties.get("connection.master") == Some(&"")
                && properties.get("connection.slave-type") == Some(&"")
                && properties.get("connection.secondaries") == Some(&"")
                && matches!(
                    properties.get("802-11-wireless.mode"),
                    Some(&"" | &"infrastructure")
                )
                && allowed_ip(*properties.get("ipv4.method")?)
                && allowed_ip(*properties.get("ipv6.method")?))
            .then(|| (uuid.to_owned(), binding.to_owned()))
        })
        .collect()
}

fn valid_uuid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
            }
        })
}

fn valid_interface(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn display_label(text: &str, fallback: &str) -> String {
    let text: String = text
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(80)
        .collect();
    let text = text.trim();
    if text.is_empty() {
        fallback.into()
    } else {
        text.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "12345678-abcd-4cda-b012-123456789abc";

    #[test]
    fn decodes_nmcli_terse_fields() {
        assert_eq!(
            fields::<3>(r"one\:two:slash\\:").unwrap(),
            ["one:two", r"slash\", ""],
        );
        assert!(fields::<2>("three:separate:fields").is_none());
        assert!(fields::<1>(r"unfinished\").is_none());
        assert!(fields::<1>(r"unknown\q").is_none());
    }

    #[test]
    fn only_explicit_permission_yes_enables_an_action() {
        let grants = parse_permissions(concat!(
            "org.freedesktop.NetworkManager.enable-disable-wifi:yes\n",
            "org.freedesktop.NetworkManager.wifi.scan:auth\n",
            "org.freedesktop.NetworkManager.network-control:no\n",
            "org.freedesktop.NetworkManager.settings.modify.system:yes\n",
        ));
        assert!(grants.radio);
        assert!(!grants.scan);
        assert!(!grants.activate);
    }

    fn wifi_context(radio: &str) -> Context {
        Context {
            hardware: "enabled".into(),
            radio: radio.into(),
            devices: parse_devices("wlan0:wifi:disconnected:"),
            permissions: Permissions {
                radio: true,
                ..Permissions::default()
            },
        }
    }

    #[test]
    fn wifi_toggle_rows_encode_the_expected_state_and_fixed_target() {
        for (radio, id, target) in [
            ("enabled", "wifi:on-to-off", "off"),
            ("disabled", "wifi:off-to-on", "on"),
        ] {
            let context = wifi_context(radio);
            let rows = connection_rows(&context);
            let row = rows.iter().find(|row| row.label == "Wi-Fi").unwrap();
            assert!(row.enabled);
            assert_eq!(row.id, id);
            assert_eq!(
                WifiToggle::from_id(&row.id).unwrap().target(&context),
                Ok(target)
            );
        }
        assert_eq!(WifiToggle::from_id("wifi"), None);
        assert_eq!(WifiToggle::from_id("wifi:on-to-on"), None);
    }

    #[test]
    fn stale_wifi_toggle_actions_reject_instead_of_reversing_state() {
        for (id, changed_radio) in [
            ("wifi:on-to-off", "disabled"),
            ("wifi:off-to-on", "enabled"),
        ] {
            let toggle = WifiToggle::from_id(id).unwrap();
            assert_eq!(
                toggle.target(&wifi_context(changed_radio)).unwrap_err(),
                "Wi-Fi radio state changed; choose the updated action",
            );
        }
    }

    #[test]
    fn wifi_toggle_still_requires_permission_hardware_and_a_wireless_device() {
        let denied = Context {
            permissions: Permissions::default(),
            ..wifi_context("enabled")
        };
        let blocked = Context {
            hardware: "disabled".into(),
            ..wifi_context("enabled")
        };
        let no_adapter = Context {
            devices: parse_devices("eth0:ethernet:connected:"),
            ..wifi_context("enabled")
        };
        for context in [denied, blocked, no_adapter, wifi_context("unknown")] {
            let rows = connection_rows(&context);
            let row = rows.iter().find(|row| row.label == "Wi-Fi").unwrap();
            assert!(!row.enabled);
            assert_eq!(row.id, "wifi");
            assert_eq!(
                WifiToggle::OnToOff.target(&context).unwrap_err(),
                "Wi-Fi radio control is unavailable",
            );
        }
    }

    #[test]
    fn device_selection_is_wireless_and_respects_binding_and_radio() {
        let (hardware, radio) = parse_radio("enabled:enabled\n").unwrap();
        let mut context = Context {
            hardware,
            radio,
            devices: parse_devices(&format!(
                "eth0:ethernet:connected:\nwlan0:wifi:disconnected:\nwlan1:wifi:connected:{UUID}\n--bad:wifi:connected:"
            )),
            permissions: Permissions::default(),
        };
        assert_eq!(context.wifi_device("").unwrap().name, "wlan1");
        assert_eq!(context.wifi_device("wlan0").unwrap().name, "wlan0");
        assert!(context.wifi_device("eth0").is_none());
        assert!(context.wifi_device("--bad").is_none());
        assert!(profile_active(&context, UUID));
        context.radio = "disabled".into();
        assert!(context.wifi_device("").is_none());
    }

    #[test]
    fn validates_saved_profile_identity_type_and_storage() {
        let rows = parse_saved(&format!(
            "{UUID}:802-3-ethernet:/disk:Wired\n{UUID}:{WIFI}::Temporary\n{UUID}:{WIFI}:/run/NetworkManager/system-connections/Temp:Volatile\n{UUID}:{WIFI}:/var/run/NetworkManager/Temp:Runtime\nbad:{WIFI}:/disk:Bad\n{UUID}:{WIFI}:/disk:Home\\: Wi-Fi"
        ));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].uuid, UUID);
        assert_eq!(rows[0].label, "Home: Wi-Fi");
        assert!(!valid_uuid(&UUID.to_uppercase()));
        assert!(!valid_uuid("--help"));
    }

    #[test]
    fn excludes_runtime_and_nonpersistent_profile_flags() {
        for flags in [
            PROFILE_UNSAVED,
            PROFILE_NM_GENERATED,
            PROFILE_VOLATILE,
            PROFILE_EXTERNAL,
        ] {
            assert!(!persistent_profile(
                "/etc/NetworkManager/system-connections/Wi-Fi",
                false,
                flags
            ));
        }
        assert!(!persistent_profile(
            "/etc/NetworkManager/system-connections/Wi-Fi",
            true,
            0
        ));
        assert!(!persistent_profile(
            "/run/NetworkManager/system-connections/Wi-Fi",
            false,
            0
        ));
        assert!(!persistent_profile(
            "/var/run/NetworkManager/system-connections/Wi-Fi",
            false,
            0
        ));
        assert!(persistent_profile(
            "/etc/NetworkManager/system-connections/Wi-Fi",
            false,
            0
        ));
    }

    #[test]
    fn only_plain_infrastructure_profiles_can_activate() {
        let profile = format!(
            concat!(
                "connection.uuid:{uuid}\nconnection.type:{kind}\n",
                "connection.interface-name:wlan0\nconnection.master:\nconnection.slave-type:\n",
                "connection.secondaries:\n802-11-wireless.mode:infrastructure\n",
                "ipv4.method:auto\nipv6.method:auto\n",
            ),
            uuid = UUID,
            kind = WIFI
        );
        assert_eq!(parse_profile_details(&profile).get(UUID).unwrap(), "wlan0");
        for (before, after) in [
            (WIFI, "802-3-ethernet"),
            ("wlan0", "--help"),
            ("connection.master:", "connection.master:br0"),
            ("connection.slave-type:", "connection.slave-type:bridge"),
            ("connection.secondaries:", "connection.secondaries:vpn"),
            ("infrastructure", "ap"),
            ("ipv4.method:auto", "ipv4.method:shared"),
            ("ipv6.method:auto", ""),
        ] {
            assert!(parse_profile_details(&profile.replace(before, after)).is_empty());
        }
    }

    #[test]
    fn sanitizes_display_labels() {
        assert_eq!(display_label("  a\u{202e}\x1b:b  ", "fallback"), "a:b");
        assert_eq!(display_label("\u{200f}\t", "fallback"), "fallback");
        assert_eq!(display_label(&"a".repeat(150), "").len(), 80);
    }

    #[test]
    fn accepts_only_unambiguous_open_or_rsn_personal_infrastructure() {
        let classify = |flags, wpa, rsn| Security::from_ap(INFRASTRUCTURE, flags, wpa, rsn);
        assert_eq!(classify(0, 0, 0), Some(Security::Open));
        assert_eq!(classify(0x2, 0, 0), Some(Security::Open));
        assert_eq!(classify(1, 0, AP_PSK | AP_CCMP), Some(Security::Psk));
        assert_eq!(
            classify(1, AP_PSK | 0x44, AP_PSK | AP_CCMP),
            Some(Security::Psk)
        );
        assert_eq!(classify(1, 0, AP_SAE | AP_CCMP), Some(Security::Sae));
        assert_eq!(
            classify(1, 0, AP_PSK | AP_SAE | AP_CCMP),
            Some(Security::Transition)
        );
        for (flag, wpa, rsn) in [
            (1, 0, 0),                          // WEP
            (1, AP_PSK | 0x44, 0),              // WPA1
            (1, 0, 0x200 | AP_CCMP),            // enterprise
            (1, 0, 0x200 | AP_PSK | AP_CCMP),   // ambiguous enterprise/personal
            (1, 0, 0x800 | AP_CCMP),            // OWE
            (1, 0, 0x1000 | AP_CCMP),           // OWE transition
            (1, 0, AP_SAE | AP_CCMP | 0x4),     // SAE with TKIP
            (1, 0, AP_PSK | AP_CCMP | 0x1),     // WEP cipher
            (1, 0, AP_PSK | AP_CCMP | 0x80000), // unknown security
            (0, 0, AP_PSK | AP_CCMP),           // inconsistent privacy flag
            (0x80, 0, 0),                       // unknown AP flags
        ] {
            assert_eq!(classify(flag, wpa, rsn), None);
        }
        assert_eq!(Security::from_ap(1, 0, 0, 0), None);
    }

    fn candidate(ap: &str, security: Option<Security>, signal: u8, connected: bool) -> AccessPoint {
        AccessPoint {
            device: OwnedObjectPath::try_from(if connected { "/dev/1" } else { "/dev/2" }).unwrap(),
            path: OwnedObjectPath::try_from(ap).unwrap(),
            interface: "wlan0".into(),
            bssid: [2, 0, 0, 0, 0, 1],
            security,
            signal,
            device_connected: connected,
            current: false,
        }
    }

    #[test]
    fn matches_exact_ssid_and_security_not_label_or_signal() {
        let expected = [0x41, 0xff];
        let lookalike = [0x41, 0xef, 0xbf, 0xbd];
        assert_eq!(
            String::from_utf8_lossy(&expected),
            String::from_utf8_lossy(&lookalike)
        );
        let id = Security::Psk.id(&encode_ssid(&expected));
        assert_eq!(id, "join:personal:psk:41ff");
        let selection = Selection::parse(&id).unwrap();
        assert_eq!(selection.ssid, expected);
        let matches = |first, second| {
            BTreeMap::from([(expected.to_vec(), first), (lookalike.to_vec(), second)])
        };
        let different = || Nearby::new(candidate("/ap/3", Some(Security::Psk), 99, false));
        let mut selected = Nearby::new(candidate("/ap/1", Some(Security::Psk), 85, true));
        selected.merge(candidate("/ap/2", Some(Security::Psk), 50, false));
        assert_eq!(
            selection
                .target(matches(selected, different()))
                .unwrap()
                .path
                .as_str(),
            "/ap/2"
        );
        for turned in [false, true] {
            let mut bands = [
                candidate("/ap/1", Some(Security::Sae), 90, false),
                candidate("/ap/2", Some(Security::Transition), 60, false),
            ];
            if turned {
                bands.reverse();
            }
            let [first, second] = bands;
            let mut mixed = Nearby::new(first);
            mixed.merge(second);
            mixed.merge(candidate("/ap/3", Some(Security::Sae), 95, false));
            assert_eq!(mixed.security, Some(Security::Transition));
            assert_eq!(mixed.target.path.as_str(), "/ap/2");
            assert_eq!(mixed.signal, 95);
        }
        let mut ambiguous = Nearby::new(candidate("/ap/1", Some(Security::Psk), 80, false));
        ambiguous.merge(candidate("/ap/2", Some(Security::Open), 30, false));
        assert!(selection.target(matches(ambiguous, different())).is_err());
        let mut unsupported = Nearby::new(candidate("/ap/1", None, 60, false));
        unsupported.merge(candidate("/ap/2", Some(Security::Psk), 80, false));
        assert!(selection.target(matches(unsupported, different())).is_err());
        for id in [
            "join:open:",
            "join:open:00",
            "join:open:0000",
            "join:open:4",
            "join:open:41FF",
            "join:open:zz",
            "join:personal:unknown:41ff",
        ] {
            assert!(Selection::parse(id).is_none());
        }
    }

    #[test]
    fn nearby_rows_are_enabled_only_when_setup_is_possible() {
        let mut current = candidate("/ap/3", Some(Security::Psk), 80, true);
        current.current = true;
        let networks = BTreeMap::from([
            (
                b"Open".to_vec(),
                Nearby::new(candidate("/ap/1", Some(Security::Open), 100, false)),
            ),
            (
                b"Secure".to_vec(),
                Nearby::new(candidate("/ap/2", Some(Security::Sae), 90, false)),
            ),
            (b"Current".to_vec(), Nearby::new(current)),
            (
                b"Other".to_vec(),
                Nearby::new(candidate("/ap/4", None, 70, false)),
            ),
        ]);
        let rows = nearby_rows(networks, true);
        assert_eq!(
            rows.iter().map(|row| row.enabled).collect::<Vec<_>>(),
            [true, true, false, false]
        );
        assert_eq!(rows[0].id, "join:open:4f70656e");
        assert_eq!(rows[1].id, "join:personal:sae:536563757265");
        assert_eq!(rows[1].label, "Secure");
        assert!(
            !nearby_rows(
                BTreeMap::from([(
                    b"Open".to_vec(),
                    Nearby::new(candidate("/ap/1", Some(Security::Open), 100, false))
                )]),
                false
            )[0]
            .enabled
        );
    }

    #[test]
    fn validates_credentials_without_echoing_them() {
        assert_eq!(Security::Open.credential("").unwrap(), None);
        assert!(Security::Open.credential("not-a-passphrase").is_err());
        for kind in [Security::Psk, Security::Transition] {
            assert_eq!(
                kind.credential(" a  key ").unwrap(),
                Some(("wpa-psk", " a  key "))
            );
            assert!(kind.credential(&"a".repeat(64)).is_ok());
            assert!(kind.credential("1234567").is_err());
            assert!(kind.credential(&"z".repeat(64)).is_err());
            assert!(kind.credential("1234567\n").is_err());
            assert!(kind.credential("1234567é").is_err());
        }
        assert_eq!(Security::Sae.credential("x").unwrap(), Some(("sae", "x")));
        assert!(Security::Sae.credential("").is_err());
        assert!(Security::Sae.credential("abc\0def").is_err());
    }

    #[test]
    fn requires_own_profile_and_control_permissions_for_local_uid() {
        let mut grants = HashMap::from([
            (NM_NETWORK_CONTROL.into(), "yes".into()),
            (NM_MODIFY_OWN.into(), "yes".into()),
            (
                "org.freedesktop.NetworkManager.settings.modify.system".into(),
                "no".into(),
            ),
        ]);
        assert!(can_join(&grants));
        grants.insert(NM_MODIFY_OWN.into(), "auth".into());
        assert!(!can_join(&grants));
        grants.remove(NM_NETWORK_CONTROL);
        assert!(!can_join(&grants));
        assert_eq!(
            local_username("tivi:x:1001:1001::/home/tivi:/bin/sh", 1001),
            Some("tivi")
        );
        assert_eq!(
            local_username("tivi:x:1001:1001:\nother:x:1001:1001:", 1001),
            None
        );
        assert_eq!(local_username("tivi:x:1001:1001:", 1000), None);
    }

    #[test]
    fn dbus_profile_is_private_and_persistence_enables_autoconnect() {
        const SSI: &[u8] = b"a:\xff";
        let target = candidate("/ap/1", Some(Security::Sae), 50, false);
        let staged = new_settings(UUID, "tivi", SSI, &target, Profile::Trial(Some("sae")));
        let saved = new_settings(
            UUID,
            "tivi",
            SSI,
            &target,
            Profile::Saved(Some(("sae", "test secret"))),
        );
        let open = new_settings(UUID, "tivi", SSI, &target, Profile::Saved(None));
        let options = Properties::new();
        let trial_options = trial_options();
        let msg = zbus::Message::method_call(NM_PATH, "AddAndActivateConnection2")
            .build(&(&staged, &target.device, &target.path, &trial_options))
            .unwrap();
        assert_eq!(
            msg.body().signature().to_string_no_parens(),
            "a{sa{sv}}ooa{sv}"
        );
        assert_eq!(
            <&str>::try_from(&trial_options["persist"]).unwrap(),
            "volatile"
        );
        assert_eq!(
            <&str>::try_from(&trial_options["bind-activation"]).unwrap(),
            "dbus-client"
        );
        let msg = zbus::Message::method_call(NM_SETTINGS_PATH, "Update2")
            .build(&(&saved, UPDATE_TO_DISK, &options))
            .unwrap();
        assert_eq!(
            msg.body().signature().to_string_no_parens(),
            "a{sa{sv}}ua{sv}"
        );
        for (settings, autoconnect) in [(&staged, false), (&saved, true), (&open, true)] {
            let connection = &settings["connection"];
            assert_eq!(
                bool::try_from(&connection["autoconnect"]).unwrap(),
                autoconnect
            );
            assert_eq!(
                Vec::<String>::try_from(connection["permissions"].clone()).unwrap(),
                ["user:tivi:"]
            );
            assert_eq!(
                Vec::<u8>::try_from(settings[WIFI]["ssid"].clone()).unwrap(),
                SSI
            );
            assert_eq!(
                <&str>::try_from(&connection["interface-name"]).unwrap(),
                "wlan0"
            );
            assert!(!connection.contains_key("psk"));
        }
        assert_eq!(
            Vec::<u8>::try_from(staged[WIFI]["bssid"].clone()).unwrap(),
            target.bssid
        );
        assert!(!saved[WIFI].contains_key("bssid"));
        assert!(!open[WIFI].contains_key("bssid"));
        let security = &saved[WIFI_SECURITY];
        assert_eq!(<&str>::try_from(&security["key-mgmt"]).unwrap(), "sae");
        assert_eq!(<&str>::try_from(&security["psk"]).unwrap(), "test secret");
        assert_eq!(u32::try_from(&security["psk-flags"]).unwrap(), 0);
        assert!(!staged[WIFI_SECURITY].contains_key("psk"));
        assert_eq!(
            u32::try_from(&staged[WIFI_SECURITY]["psk-flags"]).unwrap(),
            PSK_NOT_SAVED
        );
        assert!(!open.contains_key(WIFI_SECURITY));
    }

    #[test]
    fn skips_only_profile_acl_denials_from_the_pinned_daemon() {
        let call = zbus::Message::method_call("/profile/1", "GetSettings")
            .build(&())
            .unwrap();
        let permission_denied = "org.freedesktop.NetworkManager.Settings.PermissionDenied";
        let acl = "uid 1001 has no permission to perform this operation";
        let error = |sender, name, detail| {
            zbus::Error::from(
                zbus::Message::error(&call.header(), name)
                    .sender(sender)
                    .build(&(detail,))
                    .unwrap(),
            )
        };
        assert!(is_profile_acl_denial(
            &error(":1.2", permission_denied, acl),
            ":1.2",
            1001
        ));
        for error in [
            error(":1.3", permission_denied, acl),
            error(
                ":1.2",
                permission_denied,
                "Unable to determine UID of the request",
            ),
            error(
                ":1.2",
                permission_denied,
                "uid 1002 has no permission to perform this operation",
            ),
            error(
                ":1.2",
                "org.freedesktop.NetworkManager.Settings.Failed",
                acl,
            ),
            error(
                "org.freedesktop.DBus",
                "org.freedesktop.DBus.Error.AccessDenied",
                acl,
            ),
            zbus::Error::InvalidReply,
        ] {
            assert!(!is_profile_acl_denial(&error, ":1.2", 1001));
        }
    }

    #[test]
    fn requires_a_canonical_supplicant_interface_path() {
        assert!(is_supplicant_interface(
            "/fi/w1/wpa_supplicant1/Interfaces/0"
        ));
        for path in [
            "/",
            "/fi/w1/wpa_supplicant1/Interfaces",
            "/fi/w1/wpa_supplicant1/Interfaces/",
            "/fi/w1/wpa_supplicant1/Interfaces/wlan0",
            "/fi/w1/wpa_supplicant1/Interfaces/0/BSSs/2",
            "/fi/w1/wpa_supplicant1/InterfacesFake/0",
        ] {
            assert!(!is_supplicant_interface(path));
        }
    }

    #[test]
    fn existing_saved_profile_matches_raw_ssid_and_compatible_security() {
        let target = candidate("/ap/1", Some(Security::Sae), 50, false);
        let metadata = new_settings(UUID, "tivi", b"\xff", &target, Profile::Trial(Some("sae")));
        let msg = zbus::Message::method_call("/profile/1", "GetSettings")
            .build(&(&metadata,))
            .unwrap();
        let settings = msg.body().deserialize::<ReadSettings>().unwrap();
        for (security, ssid, matches) in [
            (Security::Transition, vec![0xff], true),
            (Security::Sae, vec![0xff], true),
            (Security::Psk, vec![0xff], false),
            (Security::Open, vec![0xff], false),
            (Security::Sae, vec![0xef, 0xbf, 0xbd], false),
        ] {
            assert_eq!(
                saved_network_matches(&settings, &Selection { ssid, security }),
                matches
            );
        }
    }

    #[test]
    fn accepts_only_unicast_bssids() {
        assert_eq!(
            parse_bssid("00:aa:BB:cc:dd:ee"),
            Some([0, 0xaa, 0xbb, 0xcc, 0xdd, 0xee])
        );
        for invalid in [
            "00:00:00:00:00:00",
            "01:aa:bb:cc:dd:ee",
            "00-aa-bb-cc-dd-ee",
            "00:aa:bb:cc:+d:ee",
        ] {
            assert!(parse_bssid(invalid).is_none());
        }
    }

    #[test]
    fn only_exact_active_connection_can_be_confirmed() {
        let target = candidate("/ap/1", Some(Security::Open), 50, false);
        let profile = OwnedObjectPath::try_from("/profile/1").unwrap();
        let values = || {
            HashMap::from([
                (
                    "Type".into(),
                    OwnedVariant::try_from(Variant::from(WIFI)).unwrap(),
                ),
                (
                    "Uuid".into(),
                    OwnedVariant::try_from(Variant::from(UUID)).unwrap(),
                ),
                (
                    "Connection".into(),
                    OwnedVariant::try_from(Variant::from(profile.clone())).unwrap(),
                ),
                (
                    "SpecificObject".into(),
                    OwnedVariant::try_from(Variant::from(target.path.clone())).unwrap(),
                ),
                (
                    "Devices".into(),
                    OwnedVariant::try_from(Variant::from(vec![target.device.clone()])).unwrap(),
                ),
                ("State".into(), OwnedVariant::from(ACTIVE_ACTIVATED)),
            ])
        };
        assert_eq!(
            active_state(&mut values(), &profile, &target, UUID).unwrap(),
            ACTIVE_ACTIVATED
        );
        for unrelated in ["Connection", "SpecificObject", "Devices", "Type", "Uuid"] {
            let mut invalid = values();
            invalid.remove(unrelated);
            assert!(active_state(&mut invalid, &profile, &target, UUID).is_err());
        }
    }

    #[tokio::test]
    async fn persistence_waits_for_activation_and_saved_outcomes_are_not_retryable() {
        use std::cell::RefCell;
        for (trial, save, handoff, result, events) in [
            (
                false,
                false,
                false,
                Err(JoinError::Trial("activation failed".into())),
                vec!["trial"],
            ),
            (
                true,
                false,
                false,
                Err(JoinError::SaveUncertain("not confirmed".into())),
                vec!["trial", "persist"],
            ),
            (
                true,
                true,
                false,
                Err(JoinError::Saved(
                    "Wi-Fi profile saved, but reconnect was not confirmed: handoff failed".into(),
                )),
                vec!["trial", "persist", "handoff"],
            ),
            (
                true,
                true,
                true,
                Ok(()),
                vec!["trial", "persist", "handoff"],
            ),
        ] {
            let calls = RefCell::new(Vec::new());
            let actual = finish_join(
                async {
                    calls.borrow_mut().push("trial");
                    trial
                        .then_some("trial activation")
                        .ok_or("activation failed".into())
                },
                async |active| {
                    assert_eq!(*active, "trial activation");
                    calls.borrow_mut().push("persist");
                    save.then_some(())
                        .ok_or(JoinError::SaveUncertain("not confirmed".into()))
                },
                async |active| {
                    assert_eq!(active, "trial activation");
                    calls.borrow_mut().push("handoff");
                    handoff.then_some(()).ok_or("handoff failed".into())
                },
            )
            .await;
            assert_eq!(actual, result);
            assert_eq!(calls.into_inner(), events);
        }
    }
}
