use std::{collections::HashMap, future::Future, time::Duration};

use tokio::time::{sleep, timeout};
use zbus::{
    Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Proxy,
    fdo::{DBusProxy, ManagedObjects, ObjectManagerProxy},
    names::OwnedUniqueName,
    proxy::{Builder, CacheProperties},
};

use super::Row;

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const SCAN_DURATION: Duration = Duration::from_secs(6);
const DEVICE_TIMEOUT: Duration = Duration::from_secs(20);

struct Bluez {
    connection: Connection,
    owner: OwnedUniqueName,
}

struct Adapter {
    path: OwnedObjectPath,
    address: String,
    powered: bool,
    devices: Vec<Device>,
}

struct Device {
    path: OwnedObjectPath,
    address: String,
    name: String,
    paired: bool,
    connected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeviceAction {
    Pair,
    Connect,
    Disconnect,
}

impl DeviceAction {
    fn for_device(device: &Device) -> Self {
        match (device.paired, device.connected) {
            (true, true) => Self::Disconnect,
            (true, false) => Self::Connect,
            (false, _) => Self::Pair,
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Pair => "Pair",
            Self::Connect => "Connect",
            Self::Disconnect => "Disconnect",
        }
    }

    fn id_segment(self) -> &'static str {
        match self {
            Self::Pair => "pair",
            Self::Connect => "connect",
            Self::Disconnect => "disconnect",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action<'a> {
    Power(bool),
    Scan,
    Device(DeviceAction, &'a str),
}

impl Action<'_> {
    fn id(self, adapter: &str) -> String {
        match self {
            Self::Power(true) => format!("{adapter}/enable"),
            Self::Power(false) => format!("{adapter}/disable"),
            Self::Scan => format!("{adapter}/scan"),
            Self::Device(action, device) => format!("{adapter}/{}/{device}", action.id_segment()),
        }
    }
}

pub(super) async fn rows() -> Result<Vec<Row>, String> {
    let (_, adapters) = read_state().await?;
    Ok(render(&adapters))
}

pub(super) async fn act(id: &str) -> Result<(), String> {
    let (address, action) = parse_id(id).ok_or("Unknown Bluetooth action")?;
    let (bluez, adapters) = read_state().await?;
    let adapter = adapters
        .iter()
        .find(|adapter| adapter.address == address)
        .ok_or("Bluetooth adapter is no longer available")?;
    let result = execute(&bluez, adapter, action).await;
    // BlueZ drops this client's discovery session and pending pairing when it leaves the bus.
    let _ = timeout(REQUEST_TIMEOUT, bluez.connection.close()).await;
    result
}

async fn read_state() -> Result<(Bluez, Vec<Adapter>), String> {
    bounded(
        REQUEST_TIMEOUT,
        "Checking Bluetooth timed out; verify the Bluetooth service is running",
        async {
            let connection = Connection::system()
                .await
                .map_err(|error| format!("Could not connect to the system bus: {error}"))?;
            let daemon = DBusProxy::new(&connection)
                .await
                .map_err(|error| format!("Could not contact the system bus: {error}"))?;
            let owner = daemon
                .get_name_owner(SERVICE.try_into().expect("valid BlueZ service name"))
                .await
                .map_err(|error| {
                    format!("BlueZ is unavailable; check the Bluetooth service: {error}")
                })?;
            let manager = ObjectManagerProxy::builder(&connection)
                .destination(owner.as_str())
                .path("/")
                .cache_properties(CacheProperties::No)
                .build()
                .await
                .map_err(|error| format!("Could not open the BlueZ object manager: {error}"))?;
            let objects = manager.get_managed_objects().await.map_err(|error| {
                format!("Could not read Bluetooth adapters and devices: {error}")
            })?;
            drop(manager);
            let adapters = adapters_from(&objects)?;
            Ok((Bluez { connection, owner }, adapters))
        },
    )
    .await
}

type Properties = HashMap<String, OwnedVariant>;

fn adapters_from(objects: &ManagedObjects) -> Result<Vec<Adapter>, String> {
    let mut adapters = HashMap::new();
    for (path, interfaces) in objects {
        if let Some(properties) = interfaces.get(ADAPTER) {
            adapters.insert(
                path.as_str(),
                Adapter {
                    path: path.clone(),
                    address: address_property(properties)?.to_owned(),
                    powered: property(properties, "Powered")?,
                    devices: Vec::new(),
                },
            );
        }
    }
    if adapters.is_empty() {
        return Err("No Bluetooth adapter found; check that the adapter is present".to_owned());
    }

    for (path, interfaces) in objects {
        let Some(properties) = interfaces.get(DEVICE) else {
            continue;
        };
        let adapter_path: &ObjectPath<'_> = property(properties, "Adapter")?;
        let Some(adapter) = adapters.get_mut(adapter_path.as_str()) else {
            continue;
        };
        let address = address_property(properties)?;
        let alias: &str = property(properties, "Alias").unwrap_or(address);
        let alias: String = alias
            .chars()
            .filter(|ch| {
                !ch.is_control() && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .take(64)
            .collect();
        let name = alias.trim();
        adapter.devices.push(Device {
            path: path.clone(),
            address: address.to_owned(),
            name: if name.is_empty() { address } else { name }.to_owned(),
            paired: property(properties, "Paired")?,
            connected: property(properties, "Connected")?,
        });
    }

    let mut adapters: Vec<_> = adapters.into_values().collect();
    adapters.sort_unstable_by(|a, b| a.address.cmp(&b.address));
    if adapters
        .windows(2)
        .any(|pair| pair[0].address == pair[1].address)
    {
        return Err("BlueZ reported duplicate Bluetooth adapter addresses".to_owned());
    }
    for adapter in &mut adapters {
        adapter
            .devices
            .sort_unstable_by(|a, b| a.address.cmp(&b.address));
        if adapter
            .devices
            .windows(2)
            .any(|pair| pair[0].address == pair[1].address)
        {
            return Err(
                "BlueZ reported duplicate device addresses on a Bluetooth adapter".to_owned(),
            );
        }
    }
    Ok(adapters)
}

fn property<'a, T: TryFrom<&'a OwnedVariant>>(
    properties: &'a Properties,
    name: &str,
) -> Result<T, String> {
    properties
        .get(name)
        .and_then(|value| T::try_from(value).ok())
        .ok_or_else(|| format!("BlueZ did not report a valid Bluetooth {name} property"))
}

fn address_property(properties: &Properties) -> Result<&str, String> {
    let address = property(properties, "Address")?;
    if valid_address(address) {
        Ok(address)
    } else {
        Err("BlueZ reported an invalid Bluetooth address".to_owned())
    }
}

fn valid_address(address: &str) -> bool {
    address.len() == 17
        && address
            .bytes()
            .enumerate()
            .all(|(index, byte)| match index % 3 {
                2 => byte == b':',
                _ => byte.is_ascii_digit() || matches!(byte, b'A'..=b'F'),
            })
}

fn parse_id(id: &str) -> Option<(&str, Action<'_>)> {
    let (adapter, action) = id.split_once('/')?;
    if !valid_address(adapter) {
        return None;
    }
    let action = match action {
        "enable" => Action::Power(true),
        "disable" => Action::Power(false),
        "scan" => Action::Scan,
        _ => {
            let (method, device) = action.split_once('/')?;
            if !valid_address(device) {
                return None;
            }
            let method = match method {
                "pair" => DeviceAction::Pair,
                "connect" => DeviceAction::Connect,
                "disconnect" => DeviceAction::Disconnect,
                _ => return None,
            };
            Action::Device(method, device)
        }
    };
    Some((adapter, action))
}

fn render(adapters: &[Adapter]) -> Vec<Row> {
    let mut rows = Vec::new();
    let multiple = adapters.len() > 1;
    for adapter in adapters {
        let qualified = |label: &str| {
            if multiple {
                format!("{label} ({})", adapter.address)
            } else {
                label.to_owned()
            }
        };
        rows.push(Row::new(
            Action::Power(!adapter.powered).id(&adapter.address),
            "Radio",
            qualified("Bluetooth"),
            if adapter.powered {
                "On · Turn off"
            } else {
                "Off · Turn on"
            },
            true,
        ));
        rows.push(Row::new(
            Action::Scan.id(&adapter.address),
            "Radio",
            qualified("Search for devices"),
            if adapter.powered {
                "Scan for 6 seconds"
            } else {
                "Turn Bluetooth on"
            },
            adapter.powered,
        ));
    }
    for (group, include) in [
        (
            "Paired devices",
            (|device: &Device| device.paired) as fn(&Device) -> bool,
        ),
        ("Other connected devices", |device: &Device| {
            !device.paired && device.connected
        }),
        ("Discovered devices", |device: &Device| {
            !device.paired && !device.connected
        }),
    ] {
        for adapter in adapters {
            for device in adapter.devices.iter().filter(|device| include(device)) {
                let action = DeviceAction::for_device(device);
                let same_name_count = adapter
                    .devices
                    .iter()
                    .filter(|other| other.name == device.name)
                    .take(2)
                    .count();
                let mut name =
                    if (!device.paired || same_name_count > 1) && device.name != device.address {
                        format!("{} ({})", device.name, device.address)
                    } else {
                        device.name.clone()
                    };
                if multiple {
                    name.push_str(&format!(" · {}", adapter.address));
                }
                let value = match (adapter.powered, action, device.connected) {
                    (false, _, true) => "Connected",
                    (false, DeviceAction::Connect, false) => "Paired · Offline",
                    (false, _, false) => "Turn Bluetooth on",
                    (true, DeviceAction::Pair, true) => "Connected · Pair",
                    (true, DeviceAction::Pair, false) => "Pair",
                    (true, DeviceAction::Connect, _) => "Paired · Connect",
                    (true, DeviceAction::Disconnect, _) => "Connected · Disconnect",
                };
                rows.push(Row::new(
                    Action::Device(action, &device.address).id(&adapter.address),
                    group,
                    name,
                    value,
                    adapter.powered,
                ));
            }
        }
    }
    rows
}

fn action_device<'a>(
    adapter: &'a Adapter,
    action: DeviceAction,
    address: &str,
) -> Result<&'a Device, String> {
    let device = adapter
        .devices
        .iter()
        .find(|device| device.address == address)
        .ok_or("Bluetooth device is no longer listed; search again")?;
    if action != DeviceAction::for_device(device) {
        return Err("Bluetooth device state changed; check the refreshed list".to_owned());
    }
    Ok(device)
}

async fn execute(bluez: &Bluez, adapter: &Adapter, action: Action<'_>) -> Result<(), String> {
    if let Action::Power(powered) = action {
        if powered == adapter.powered {
            return Ok(());
        }
        return bounded(
            REQUEST_TIMEOUT,
            "Changing Bluetooth power timed out; check the refreshed radio state",
            async {
                let proxy = proxy(bluez, &adapter.path, ADAPTER).await?;
                proxy
                    .set_property("Powered", powered)
                    .await
                    .map_err(|error| format!("Could not change Bluetooth power; check Bluetooth permissions and radio blocks: {error}"))
            },
        )
        .await;
    }
    if !adapter.powered {
        return Err("Turn Bluetooth on first".to_owned());
    }
    match action {
        Action::Power(_) => unreachable!(),
        Action::Scan => scan(bluez, adapter).await,
        Action::Device(action, address) => {
            let device = action_device(adapter, action, address)?;
            let method = action.method();
            let timed_out =
                format!("Bluetooth {method} timed out; check the refreshed device state");
            bounded(DEVICE_TIMEOUT, &timed_out, async {
                let proxy = proxy(bluez, &device.path, DEVICE).await?;
                proxy.call::<_, _, ()>(method, &()).await.map_err(|error| {
                    if action == DeviceAction::Pair {
                        format!("Bluetooth pairing failed; put the device in pairing mode. If it needs a PIN or confirmation, use your normal Bluetooth pairing interface: {error}")
                    } else {
                        format!("Bluetooth {method} failed: {error}")
                    }
                })
            })
            .await
        }
    }
}

async fn scan(bluez: &Bluez, adapter: &Adapter) -> Result<(), String> {
    let proxy = bounded(
        REQUEST_TIMEOUT,
        "Opening the Bluetooth adapter timed out",
        proxy(bluez, &adapter.path, ADAPTER),
    )
    .await?;
    bounded(
        REQUEST_TIMEOUT,
        "Starting Bluetooth discovery timed out",
        async {
            proxy
                .call::<_, _, ()>("StartDiscovery", &())
                .await
                .map_err(|error| format!("Could not start Bluetooth discovery: {error}"))
        },
    )
    .await?;
    sleep(SCAN_DURATION).await;
    bounded(
        REQUEST_TIMEOUT,
        "Stopping Bluetooth discovery timed out",
        async {
            proxy
                .call::<_, _, ()>("StopDiscovery", &())
                .await
                .map_err(|error| format!("Could not stop Bluetooth discovery: {error}"))
        },
    )
    .await
}

async fn proxy<'a>(
    bluez: &'a Bluez,
    path: &'a OwnedObjectPath,
    interface: &'static str,
) -> Result<Proxy<'a>, String> {
    Builder::new(&bluez.connection)
        .destination(bluez.owner.as_str())
        .path(path.as_str())
        .interface(interface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|error| format!("Could not open the Bluetooth interface: {error}"))
}

async fn bounded<T>(
    duration: Duration,
    timed_out: &str,
    future: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    timeout(duration, future)
        .await
        .map_err(|_| timed_out.to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant;

    const ADAPTER_ADDRESS: &str = "AA:BB:CC:DD:EE:FF";
    const HEADSET: &str = "A0:01:02:03:04:05";
    const REMOTE: &str = "B0:01:02:03:04:05";
    const SPEAKER: &str = "C0:01:02:03:04:05";
    const GAMEPAD: &str = "D0:01:02:03:04:05";

    fn object_path(path: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(path).unwrap()
    }

    fn fixture(adapter_path: &str, powered: bool, remote_name: &str) -> ManagedObjects {
        let mut objects = ManagedObjects::from([(
            object_path(adapter_path),
            HashMap::from([(
                ADAPTER.try_into().unwrap(),
                HashMap::from([
                    (
                        "Address".into(),
                        OwnedVariant::try_from(Variant::from(ADAPTER_ADDRESS)).unwrap(),
                    ),
                    ("Powered".into(), OwnedVariant::from(powered)),
                ]),
            )]),
        )]);
        for (address, alias, paired, connected) in [
            (HEADSET, "Headset", false, false),
            (REMOTE, remote_name, true, true),
            (SPEAKER, "Living room speaker", true, false),
            (GAMEPAD, "", false, true),
        ] {
            objects.insert(
                object_path(&format!("{adapter_path}/dev_{}", address.replace(':', "_"))),
                HashMap::from([(
                    DEVICE.try_into().unwrap(),
                    HashMap::from([
                        (
                            "Adapter".into(),
                            OwnedVariant::try_from(Variant::from(
                                ObjectPath::try_from(adapter_path).unwrap(),
                            ))
                            .unwrap(),
                        ),
                        (
                            "Address".into(),
                            OwnedVariant::try_from(Variant::from(address)).unwrap(),
                        ),
                        (
                            "Alias".into(),
                            OwnedVariant::try_from(Variant::from(alias)).unwrap(),
                        ),
                        ("Paired".into(), OwnedVariant::from(paired)),
                        ("Connected".into(), OwnedVariant::from(connected)),
                    ]),
                )]),
            );
        }
        objects
    }

    #[test]
    fn shows_live_adapter_and_device_states_in_groups() {
        let adapters =
            adapters_from(&fixture("/org/bluez/hci0", true, "TV\n Remote\u{202e}")).unwrap();
        let rows = render(&adapters);
        let states: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row.group,
                    row.label.as_str(),
                    row.value.as_str(),
                    row.enabled,
                )
            })
            .collect();
        assert_eq!(
            states,
            [
                ("Radio", "Bluetooth", "On · Turn off", true),
                ("Radio", "Search for devices", "Scan for 6 seconds", true),
                (
                    "Paired devices",
                    "TV Remote",
                    "Connected · Disconnect",
                    true
                ),
                (
                    "Paired devices",
                    "Living room speaker",
                    "Paired · Connect",
                    true
                ),
                ("Other connected devices", GAMEPAD, "Connected · Pair", true),
                (
                    "Discovered devices",
                    "Headset (A0:01:02:03:04:05)",
                    "Pair",
                    true
                ),
            ]
        );
        assert!(rows.iter().all(|row| parse_id(&row.id).is_some()));
    }

    #[test]
    fn radio_off_leaves_only_enable_action_and_ids_outlive_alias_and_path_changes() {
        let old = render(&adapters_from(&fixture("/org/bluez/hci0", true, "TV Remote")).unwrap());
        let new = render(&adapters_from(&fixture("/org/bluez/hci3", false, "New name")).unwrap());

        assert_eq!(
            parse_id(&new[0].id),
            Some((ADAPTER_ADDRESS, Action::Power(true)))
        );
        assert!(new[0].enabled);
        assert_eq!(new[0].value, "Off · Turn on");
        assert!(new[1..].iter().all(|row| !row.enabled));
        assert!(
            old[1..]
                .iter()
                .zip(&new[1..])
                .all(|(previous, current)| previous.id == current.id)
        );
    }

    #[test]
    fn rejects_stale_actions_and_unknown_addresses() {
        let adapters = adapters_from(&fixture("/org/bluez/hci0", true, "TV Remote")).unwrap();
        let adapter = &adapters[0];
        for (method, address) in [
            (DeviceAction::Connect, REMOTE),
            (DeviceAction::Disconnect, SPEAKER),
            (DeviceAction::Pair, REMOTE),
            (DeviceAction::Connect, HEADSET),
            (DeviceAction::Disconnect, "CC:01:02:03:04:05"),
        ] {
            assert!(action_device(adapter, method, address).is_err());
        }
        assert_eq!(
            action_device(adapter, DeviceAction::Disconnect, REMOTE)
                .unwrap()
                .path
                .as_str(),
            "/org/bluez/hci0/dev_B0_01_02_03_04_05"
        );
    }

    #[test]
    fn rejects_malformed_or_unsupported_action_ids() {
        for id in [
            "",
            "AA:BB:CC:DD:EE:FF/enable/",
            "aa:BB:CC:DD:EE:FF/scan",
            "AA:BB:CC:DD:EE:FG/scan",
            "AA:BB:CC:DD:EE:FF/forget/A0:01:02:03:04:05",
            "AA:BB:CC:DD:EE:FF/pair/../hci0",
            "AA:BB:CC:DD:EE:FF/pair/A0:01:02:03:04:05\n",
            "AA:BB:CC:DD:EE:FF/pair/A0:01:02:03:04:05/extra",
        ] {
            assert_eq!(parse_id(id), None, "{id:?}");
        }
    }

    #[test]
    fn missing_adapter_or_required_state_is_an_error() {
        assert!(adapters_from(&ManagedObjects::new()).is_err());
        let mut objects = fixture("/org/bluez/hci0", true, "TV Remote");
        objects
            .get_mut(&object_path("/org/bluez/hci0"))
            .unwrap()
            .get_mut(ADAPTER)
            .unwrap()
            .remove("Powered");
        assert!(adapters_from(&objects).is_err());
    }
}
