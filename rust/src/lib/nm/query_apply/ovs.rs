// SPDX-License-Identifier: Apache-2.0

use std::collections::HashSet;

use super::{
    super::{
        NmConnectionMatcher,
        connection::is_uuid,
        error::nm_error_to_nmstate,
        nm_dbus::{NmApi, NmConnection, NmDevice, NmDeviceState, NmIfaceType},
        show::fill_iface_by_nm_conn_data,
    },
    connection::delete_connections,
};
use crate::{
    ErrorKind, Interface, InterfaceType, MergedInterface, MergedInterfaces,
    NetworkState, NmstateError,
    ovsdb::{NM_OVS_CONNECTION_UUID, OvsDbConnection, OvsNmOwnedNames},
};

// When OVS system interface got detached from OVS bridge, we should remove its
// ovs port also.
pub(crate) async fn delete_orphan_ovs_ports(
    nm_api: &mut NmApi<'_>,
    merged_ifaces: &MergedInterfaces,
    conn_matcher: &NmConnectionMatcher,
    nm_conns_to_activate: &[NmConnection],
) -> Result<(), NmstateError> {
    let mut orphan_ovs_port_uuids: Vec<&str> = Vec::new();
    let uuid_to_activate: HashSet<&str> = nm_conns_to_activate
        .iter()
        .filter_map(|c| c.uuid())
        .collect();
    for iface in merged_ifaces
        .kernel_ifaces
        .values()
        .filter(|i| i.is_changed())
    {
        if iface
            .for_apply
            .as_ref()
            .and_then(|i| i.base_iface().controller_type.as_ref())
            != Some(&InterfaceType::OvsBridge)
            && iface_was_ovs_sys_iface(iface)
        {
            let ovs_iface_nm_conns = conn_matcher.get_saved_by_name_type(
                iface.merged.name(),
                &NmIfaceType::from(&iface.merged.iface_type()),
            );

            for ovs_port_name in ovs_iface_nm_conns
                .filter_map(|ovs_iface_nm_conn| ovs_iface_nm_conn.controller())
            {
                if is_uuid(ovs_port_name) {
                    // The OVS bond might still have ports even
                    // specified interface detached, this OVS bond will
                    // be included in `nm_conns_to_activate()`, we just
                    // do not remove connection pending for activation.
                    if !uuid_to_activate.contains(ovs_port_name) {
                        log::info!(
                            "Deleting orphan OVS port connection {} as \
                             interface {}({}) detached from OVS bridge",
                            ovs_port_name,
                            iface.merged.name(),
                            iface.merged.iface_type()
                        );
                        orphan_ovs_port_uuids.push(ovs_port_name);
                    }
                } else {
                    for ovs_port_nm_conn in conn_matcher.get_saved_by_name_type(
                        ovs_port_name,
                        &NmIfaceType::OvsPort,
                    ) {
                        if let Some(uuid) = ovs_port_nm_conn.uuid() {
                            // The OVS bond might still have ports even
                            // specified interface detached, this OVS bond will
                            // be included in `nm_conns_to_activate()`, we just
                            // do not remove connection pending for activation.
                            if !uuid_to_activate.contains(uuid) {
                                log::info!(
                                    "Deleting orphan OVS port connection {} \
                                     as interface {}({}) detached from OVS \
                                     bridge",
                                    uuid,
                                    iface.merged.name(),
                                    iface.merged.iface_type()
                                );
                                orphan_ovs_port_uuids.push(uuid);
                            }
                        }
                    }
                }
            }
        }
    }
    delete_connections(nm_api, orphan_ovs_port_uuids.as_slice()).await
}

fn iface_was_ovs_sys_iface(iface: &MergedInterface) -> bool {
    iface
        .current
        .as_ref()
        .and_then(|i| i.base_iface().controller_type.as_ref())
        == Some(&InterfaceType::OvsBridge)
}

pub(crate) fn merge_ovs_netdev_tun_iface(
    net_state: &mut NetworkState,
    conn_matcher: &NmConnectionMatcher,
) {
    for iface in net_state
        .interfaces
        .kernel_ifaces
        .values_mut()
        .filter(|i| i.iface_type() == InterfaceType::OvsInterface)
    {
        if let Some(nm_conn) = conn_matcher
            .get_applied_by_name_type(iface.name(), &NmIfaceType::Tun)
        {
            fill_iface_by_nm_conn_data(iface, Some(nm_conn), None, None);
        }
    }
}

// A desired up OVS bridge/port/interface is applied successfully only when
// NetworkManager has stamped `NM.connection.uuid` into the matching OVSDB row
// and the device is activated. An OVS interface may stay in ip-config while
// DHCP waits for a lease. Failed, deactivating, and pre-IP states must not
// verify, and a bridge or port must be activated.
pub(crate) async fn verify_desired_ovs_nm_adoption(
    merged_ifaces: &MergedInterfaces,
) -> Result<(), NmstateError> {
    let targets = collect_ovs_adoption_targets(merged_ifaces);
    if targets.is_empty() {
        return Ok(());
    }
    let mut nm_api = NmApi::new().await.map_err(nm_error_to_nmstate)?;
    let devices = nm_api.devices_get().await.map_err(nm_error_to_nmstate)?;
    let mut cli = OvsDbConnection::new().await?;
    let owned = cli.nm_owned_names().await?;
    assess_ovs_adoption(&targets, &devices, &owned)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum OvsAdoptionRole {
    Bridge,
    Port,
    Interface,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OvsAdoptionTarget {
    name: String,
    role: OvsAdoptionRole,
    device_type: NmIfaceType,
}

struct OvsPortSpec {
    bridge_name: String,
    port_name: String,
    members: Option<Vec<String>>,
}

fn collect_ovs_adoption_targets(
    merged_ifaces: &MergedInterfaces,
) -> Vec<OvsAdoptionTarget> {
    let mut bridge_names: Vec<String> = Vec::new();
    let mut ovs_iface_names: Vec<String> = Vec::new();
    let mut ports: Vec<OvsPortSpec> = Vec::new();

    for merged in merged_ifaces.iter() {
        let Some(iface) = merged.for_verify.as_ref() else {
            continue;
        };
        if !iface.is_up() {
            continue;
        }
        match iface {
            Interface::OvsBridge(bridge) => {
                bridge_names.push(bridge.base.name.clone());
                for port in bridge.port_confs() {
                    let members = port.bond.as_ref().map(|bond| {
                        bond.ports()
                            .into_iter()
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    });
                    ports.push(OvsPortSpec {
                        bridge_name: bridge.base.name.clone(),
                        port_name: port.name.clone(),
                        members,
                    });
                }
            }
            Interface::OvsInterface(iface) => {
                ovs_iface_names.push(iface.base.name.clone());
            }
            _ => {}
        }
    }

    let mut targets: Vec<OvsAdoptionTarget> = Vec::new();
    for bridge_name in &bridge_names {
        push_adoption_target(
            &mut targets,
            bridge_name,
            OvsAdoptionRole::Bridge,
            NmIfaceType::OvsBridge,
        );
    }
    for port in &ports {
        if is_explicitly_ignored(merged_ifaces, &port.port_name) {
            continue;
        }
        push_adoption_target(
            &mut targets,
            &port.port_name,
            OvsAdoptionRole::Port,
            NmIfaceType::OvsPort,
        );
        if let Some(members) = &port.members {
            for member in members {
                push_interface_target(
                    &mut targets,
                    merged_ifaces,
                    &port.bridge_name,
                    member,
                );
            }
        } else {
            push_interface_target(
                &mut targets,
                merged_ifaces,
                &port.bridge_name,
                &port.port_name,
            );
        }
    }
    for iface_name in &ovs_iface_names {
        push_adoption_target(
            &mut targets,
            iface_name,
            OvsAdoptionRole::Interface,
            NmIfaceType::OvsIface,
        );
    }
    targets.sort_by(|left, right| {
        left.role
            .cmp(&right.role)
            .then_with(|| left.name.cmp(&right.name))
    });
    targets
}

fn push_interface_target(
    targets: &mut Vec<OvsAdoptionTarget>,
    merged_ifaces: &MergedInterfaces,
    bridge_name: &str,
    iface_name: &str,
) {
    if is_explicitly_ignored(merged_ifaces, iface_name) {
        return;
    }
    push_adoption_target(
        targets,
        iface_name,
        OvsAdoptionRole::Interface,
        interface_device_type(merged_ifaces, bridge_name, iface_name),
    );
}

fn push_adoption_target(
    targets: &mut Vec<OvsAdoptionTarget>,
    name: &str,
    role: OvsAdoptionRole,
    device_type: NmIfaceType,
) {
    if name.is_empty() {
        return;
    }
    if let Some(existing) = targets
        .iter_mut()
        .find(|target| target.name == name && target.role == role)
    {
        // The same OVS internal port can be reached from the bridge port list
        // and from an explicit ovs-interface. Prefer the ovs-interface device.
        if device_type == NmIfaceType::OvsIface {
            existing.device_type = NmIfaceType::OvsIface;
        }
        return;
    }
    targets.push(OvsAdoptionTarget {
        name: name.to_string(),
        role,
        device_type,
    });
}

fn is_explicitly_ignored(merged_ifaces: &MergedInterfaces, name: &str) -> bool {
    merged_ifaces.iter().any(|iface| {
        iface.merged.name() == name
            && iface
                .desired
                .as_ref()
                .is_some_and(|desired| desired.is_ignore())
    })
}

fn interface_device_type(
    merged_ifaces: &MergedInterfaces,
    bridge_name: &str,
    iface_name: &str,
) -> NmIfaceType {
    let ovs_iface = merged_ifaces.iter().any(|iface| {
        iface.merged.name() == iface_name
            && iface.merged.iface_type() == InterfaceType::OvsInterface
    });
    if ovs_iface || (!bridge_name.is_empty() && iface_name == bridge_name) {
        return NmIfaceType::OvsIface;
    }
    if let Some(iface) = merged_ifaces.kernel_ifaces.get(iface_name) {
        let nm_type = NmIfaceType::from(&iface.merged.iface_type());
        if nm_type != NmIfaceType::Unknown && nm_type != NmIfaceType::Tun {
            return nm_type;
        }
    }
    NmIfaceType::OvsIface
}

fn assess_ovs_adoption(
    targets: &[OvsAdoptionTarget],
    devices: &[NmDevice],
    owned: &OvsNmOwnedNames,
) -> Result<(), NmstateError> {
    for target in targets {
        let device = find_nm_device(
            devices,
            &target.name,
            target.device_type,
            target.role,
        );
        let operational = device.is_some_and(|dev| {
            nm_device_state_is_operational(&dev.state, target.role)
        });
        let has_owner = target_is_nm_owned(owned, target);
        if operational && has_owner {
            continue;
        }
        return Err(adoption_error(target, device, has_owner));
    }
    Ok(())
}

fn target_is_nm_owned(
    owned: &OvsNmOwnedNames,
    target: &OvsAdoptionTarget,
) -> bool {
    let names = match target.role {
        OvsAdoptionRole::Bridge => &owned.bridges,
        OvsAdoptionRole::Port => &owned.ports,
        OvsAdoptionRole::Interface => &owned.interfaces,
    };
    names.contains(&target.name)
}

fn find_nm_device<'a>(
    devices: &'a [NmDevice],
    name: &str,
    device_type: NmIfaceType,
    role: OvsAdoptionRole,
) -> Option<&'a NmDevice> {
    let mut fallback = None;
    let mut operational = None;
    for dev in devices
        .iter()
        .filter(|dev| dev.name == name && device_type_matches(dev, device_type))
    {
        if dev.state == NmDeviceState::Activated {
            return Some(dev);
        }
        if nm_device_state_is_operational(&dev.state, role)
            && operational.is_none()
        {
            operational = Some(dev);
        }
        if fallback.is_none() {
            fallback = Some(dev);
        }
    }
    operational.or(fallback)
}

// ip-config, ip-check, and secondaries are operational only for an OVS
// interface. DHCP can stay in ip-config until a lease arrives. A bridge or
// port has no IP configuration of its own and is adopted only once activated.
fn nm_device_state_is_operational(
    state: &NmDeviceState,
    role: OvsAdoptionRole,
) -> bool {
    match role {
        OvsAdoptionRole::Bridge | OvsAdoptionRole::Port => {
            *state == NmDeviceState::Activated
        }
        OvsAdoptionRole::Interface => matches!(
            state,
            NmDeviceState::Activated
                | NmDeviceState::IpConfig
                | NmDeviceState::IpCheck
                | NmDeviceState::Secondaries
        ),
    }
}

fn expected_nm_device_state(role: OvsAdoptionRole) -> &'static str {
    match role {
        OvsAdoptionRole::Interface => "'activated' or 'ip-config'",
        OvsAdoptionRole::Bridge | OvsAdoptionRole::Port => "'activated'",
    }
}

fn device_type_matches(dev: &NmDevice, expected: NmIfaceType) -> bool {
    dev.iface_type == expected
        || (expected == NmIfaceType::Ethernet
            && dev.iface_type == NmIfaceType::Veth)
}

fn adoption_error(
    target: &OvsAdoptionTarget,
    device: Option<&NmDevice>,
    owned: bool,
) -> NmstateError {
    let (role, table) = match target.role {
        OvsAdoptionRole::Bridge => ("bridge", "Bridge"),
        OvsAdoptionRole::Port => ("port", "Port"),
        OvsAdoptionRole::Interface => ("interface", "Interface"),
    };
    let device_desc = match device {
        Some(dev)
            if nm_device_state_is_operational(&dev.state, target.role) =>
        {
            format!(
                "NetworkManager device state is '{}'",
                nm_device_state_name(&dev.state)
            )
        }
        Some(dev) => format!(
            "NetworkManager device state is '{}' (reason {:?}), expected {}",
            nm_device_state_name(&dev.state),
            dev.state_reason,
            expected_nm_device_state(target.role)
        ),
        None => format!(
            "NetworkManager has no {} device '{}'",
            nm_iface_type_name(target.device_type),
            target.name
        ),
    };
    let ownership_desc = if owned {
        format!("OVSDB {table} external_ids contains {NM_OVS_CONNECTION_UUID}")
    } else {
        format!(
            "OVSDB {table} external_ids is missing {NM_OVS_CONNECTION_UUID}"
        )
    };
    NmstateError::new(
        ErrorKind::VerificationError,
        format!(
            "OVS {role} '{}' was not adopted by NetworkManager: \
             {device_desc}; {ownership_desc}",
            target.name
        ),
    )
}

fn nm_device_state_name(state: &NmDeviceState) -> &'static str {
    match state {
        NmDeviceState::Unknown => "unknown",
        NmDeviceState::Unmanaged => "unmanaged",
        NmDeviceState::Unavailable => "unavailable",
        NmDeviceState::Disconnected => "disconnected",
        NmDeviceState::Prepare => "prepare",
        NmDeviceState::Config => "config",
        NmDeviceState::NeedAuth => "need-auth",
        NmDeviceState::IpConfig => "ip-config",
        NmDeviceState::IpCheck => "ip-check",
        NmDeviceState::Secondaries => "secondaries",
        NmDeviceState::Activated => "activated",
        NmDeviceState::Deactivating => "deactivating",
        NmDeviceState::Failed => "failed",
    }
}

fn nm_iface_type_name(iface_type: NmIfaceType) -> &'static str {
    match iface_type {
        NmIfaceType::OvsBridge => "ovs-bridge",
        NmIfaceType::OvsPort => "ovs-port",
        NmIfaceType::OvsIface => "ovs-interface",
        NmIfaceType::Ethernet | NmIfaceType::Veth => "ethernet",
        _ => "matching",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::{Interfaces, MergedInterfaces};

    fn device(
        name: &str,
        iface_type: NmIfaceType,
        state: NmDeviceState,
    ) -> NmDevice {
        NmDevice {
            name: name.to_string(),
            iface_type,
            state,
            real: true,
            ..NmDevice::default()
        }
    }

    fn target(
        name: &str,
        role: OvsAdoptionRole,
        device_type: NmIfaceType,
    ) -> OvsAdoptionTarget {
        OvsAdoptionTarget {
            name: name.to_string(),
            role,
            device_type,
        }
    }

    fn owned_rows(name: &str) -> OvsNmOwnedNames {
        let mut owned = OvsNmOwnedNames::default();
        owned.bridges.insert(name.to_string());
        owned.ports.insert(name.to_string());
        owned.interfaces.insert(name.to_string());
        owned
    }

    #[test]
    fn activated_owned_ovs_interface_passes() {
        let name = "repro-br";
        assess_ovs_adoption(
            &[target(
                name,
                OvsAdoptionRole::Interface,
                NmIfaceType::OvsIface,
            )],
            &[device(
                name,
                NmIfaceType::OvsIface,
                NmDeviceState::Activated,
            )],
            &owned_rows(name),
        )
        .unwrap();
    }

    #[test]
    fn failed_or_deactivating_without_ownership_is_rejected() {
        for state in [NmDeviceState::Failed, NmDeviceState::Deactivating] {
            let err = assess_ovs_adoption(
                &[target(
                    "repro-br",
                    OvsAdoptionRole::Interface,
                    NmIfaceType::OvsIface,
                )],
                &[device("repro-br", NmIfaceType::OvsIface, state.clone())],
                &OvsNmOwnedNames::default(),
            )
            .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::VerificationError);
            let msg = err.msg();
            assert!(msg.contains("repro-br"), "{msg}");
            assert!(msg.contains("NetworkManager"), "{msg}");
            assert!(msg.contains(NM_OVS_CONNECTION_UUID), "{msg}");
            assert!(msg.contains(nm_device_state_name(&state)), "{msg}");
        }
    }

    #[test]
    fn in_progress_activation_is_not_adoption() {
        let err = assess_ovs_adoption(
            &[target(
                "repro-br",
                OvsAdoptionRole::Bridge,
                NmIfaceType::OvsBridge,
            )],
            &[device(
                "repro-br",
                NmIfaceType::OvsBridge,
                NmDeviceState::IpConfig,
            )],
            &owned_rows("repro-br"),
        )
        .unwrap_err();
        assert!(err.msg().contains("ip-config"), "{}", err.msg());
        assert!(err.msg().contains("expected 'activated'"), "{}", err.msg());
    }

    #[test]
    fn interface_ip_states_with_ownership_are_adopted() {
        for state in [
            NmDeviceState::IpConfig,
            NmDeviceState::IpCheck,
            NmDeviceState::Secondaries,
        ] {
            assess_ovs_adoption(
                &[target(
                    "br-ex",
                    OvsAdoptionRole::Interface,
                    NmIfaceType::OvsIface,
                )],
                &[device("br-ex", NmIfaceType::OvsIface, state)],
                &owned_rows("br-ex"),
            )
            .unwrap();
        }
    }

    #[test]
    fn interface_ip_config_without_ownership_is_rejected() {
        let err = assess_ovs_adoption(
            &[target(
                "br-ex",
                OvsAdoptionRole::Interface,
                NmIfaceType::OvsIface,
            )],
            &[device(
                "br-ex",
                NmIfaceType::OvsIface,
                NmDeviceState::IpConfig,
            )],
            &OvsNmOwnedNames::default(),
        )
        .unwrap_err();
        assert!(err.msg().contains("missing"), "{}", err.msg());
    }

    #[test]
    fn activated_without_ovsdb_uuid_is_rejected() {
        let err = assess_ovs_adoption(
            &[
                target("br0", OvsAdoptionRole::Bridge, NmIfaceType::OvsBridge),
                target("br0", OvsAdoptionRole::Port, NmIfaceType::OvsPort),
                target(
                    "br0",
                    OvsAdoptionRole::Interface,
                    NmIfaceType::OvsIface,
                ),
            ],
            &[
                device("br0", NmIfaceType::OvsBridge, NmDeviceState::Activated),
                device("br0", NmIfaceType::OvsPort, NmDeviceState::Activated),
                device("br0", NmIfaceType::OvsIface, NmDeviceState::Activated),
            ],
            &OvsNmOwnedNames::default(),
        )
        .unwrap_err();
        assert!(err.msg().contains("OVS bridge 'br0'"), "{}", err.msg());
        assert!(err.msg().contains("missing"), "{}", err.msg());
    }

    #[test]
    fn veth_device_satisfies_ethernet_ovs_port_interface() {
        let mut owned = OvsNmOwnedNames::default();
        owned.interfaces.insert("eth1".to_string());
        assess_ovs_adoption(
            &[target(
                "eth1",
                OvsAdoptionRole::Interface,
                NmIfaceType::Ethernet,
            )],
            &[device("eth1", NmIfaceType::Veth, NmDeviceState::Activated)],
            &owned,
        )
        .unwrap();
    }

    #[test]
    fn desired_up_bridge_tracks_bridge_port_and_interfaces() {
        let desired: Interfaces = serde_yaml::from_str(
            r#"
- name: eth2
  type: ethernet
  state: up
- name: eth1
  type: ethernet
  state: ignore
- name: br0
  type: ovs-bridge
  state: up
  bridge:
    allow-extra-ports: true
    options:
      datapath: netdev
    port:
    - name: eth1
    - name: eth2
- name: br0
  type: ovs-interface
  state: up
  ipv4:
    enabled: false
  ipv6:
    enabled: false
"#,
        )
        .unwrap();
        let current: Interfaces = serde_yaml::from_str(
            r#"
- name: eth1
  type: ethernet
  state: up
- name: eth2
  type: ethernet
  state: up
"#,
        )
        .unwrap();
        let merged =
            MergedInterfaces::new(desired, current, Default::default(), false)
                .unwrap();
        let got: HashSet<_> = collect_ovs_adoption_targets(&merged)
            .into_iter()
            .map(|target| (target.name, target.role, target.device_type))
            .collect();
        let expected = HashSet::from([
            (
                "br0".to_string(),
                OvsAdoptionRole::Bridge,
                NmIfaceType::OvsBridge,
            ),
            (
                "br0".to_string(),
                OvsAdoptionRole::Port,
                NmIfaceType::OvsPort,
            ),
            (
                "br0".to_string(),
                OvsAdoptionRole::Interface,
                NmIfaceType::OvsIface,
            ),
            (
                "eth2".to_string(),
                OvsAdoptionRole::Port,
                NmIfaceType::OvsPort,
            ),
            (
                "eth2".to_string(),
                OvsAdoptionRole::Interface,
                NmIfaceType::Ethernet,
            ),
        ]);
        assert_eq!(got, expected);
    }

    #[test]
    fn absent_bridge_is_not_an_adoption_target() {
        let desired: Interfaces = serde_yaml::from_str(
            r#"
- name: br0
  type: ovs-bridge
  state: absent
"#,
        )
        .unwrap();
        let current: Interfaces = serde_yaml::from_str(
            r#"
- name: br0
  type: ovs-bridge
  state: up
  bridge:
    port:
    - name: br0
- name: br0
  type: ovs-interface
  state: up
"#,
        )
        .unwrap();
        let merged =
            MergedInterfaces::new(desired, current, Default::default(), false)
                .unwrap();
        assert!(collect_ovs_adoption_targets(&merged).is_empty());
    }
}
