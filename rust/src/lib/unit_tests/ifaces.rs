// SPDX-License-Identifier: Apache-2.0

use std::collections::HashMap;

use crate::{
    BondMode, ErrorKind, HsrProtocol, Interface, InterfaceState, InterfaceType,
    Interfaces, MergedInterface, MergedInterfaces,
    unit_tests::testlib::{
        get_mac, log_capture, new_eth_iface, new_ovs_br_iface, new_ovs_iface,
        new_unknown_iface, new_vlan_iface,
    },
};

#[test]
fn test_resolve_unknown_type_absent_eth() {
    let mut cur_ifaces = Interfaces::new();
    cur_ifaces.push(new_eth_iface("eth2"));
    cur_ifaces.push(new_eth_iface("eth1"));

    let mut absent_iface = new_unknown_iface("eth1");
    absent_iface.base_iface_mut().state = InterfaceState::Absent;
    let mut ifaces = Interfaces::new();
    ifaces.push(absent_iface);

    let merged_ifaces =
        MergedInterfaces::new(ifaces, cur_ifaces, Default::default(), false)
            .unwrap();

    let iface = merged_ifaces
        .get_iface("eth1", InterfaceType::Ethernet)
        .unwrap();
    let apply_iface = iface.for_apply.as_ref().unwrap();

    assert_eq!(apply_iface.iface_type(), InterfaceType::Ethernet);
    assert!(apply_iface.is_absent());
}

#[test]
fn test_resolve_unknown_type_absent_multiple() {
    let mut cur_ifaces = Interfaces::new();
    cur_ifaces.push(new_ovs_br_iface("br0", &["br0", "p1", "p2"]));
    cur_ifaces.push(new_ovs_iface("br0", "br0"));
    cur_ifaces.push(new_ovs_iface("p1", "br0"));
    cur_ifaces.push(new_ovs_iface("p2", "br0"));

    let mut absent_iface = new_unknown_iface("br0");
    absent_iface.base_iface_mut().state = InterfaceState::Absent;
    let mut ifaces = Interfaces::new();
    ifaces.push(absent_iface);

    let merged_ifaces =
        MergedInterfaces::new(ifaces, cur_ifaces, Default::default(), false)
            .unwrap();

    let iface = merged_ifaces
        .get_iface("br0", InterfaceType::OvsBridge)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();

    assert!(iface.is_absent());

    let iface = merged_ifaces
        .get_iface("br0", InterfaceType::OvsInterface)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();

    assert!(iface.is_absent());
}

#[test]
fn test_vlan_over_ethernet_can_exist_after_ethernet_absent() {
    let mut current = Interfaces::new();
    current.push(new_eth_iface("eth0"));
    current.push(new_vlan_iface("eth0.10", "eth0", 10));

    let mut desired = Interfaces::new();
    let mut eth0 = new_eth_iface("eth0");
    eth0.base_iface_mut().state = InterfaceState::Absent;
    desired.push(eth0);

    let merged_ifaces =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let iface = merged_ifaces
        .get_iface("eth0", InterfaceType::Ethernet)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();
    assert!(iface.is_absent());
    assert!(
        merged_ifaces
            .get_iface("eth0.10", InterfaceType::Vlan)
            .unwrap()
            .for_apply
            .is_none()
    );
}

#[test]
fn test_check_orphan_vlan_change_parent() {
    let mut current = Interfaces::new();
    current.push(new_eth_iface("eth0"));
    current.push(new_vlan_iface("eth0.10", "eth0", 10));
    current.push(new_eth_iface("eth1"));

    let mut desired = Interfaces::new();
    let mut eth0 = new_eth_iface("eth0");
    eth0.base_iface_mut().state = InterfaceState::Absent;
    desired.push(eth0);
    desired.push(new_vlan_iface("eth0.10", "eth1", 10));
    desired.push(new_eth_iface("eth1"));

    let merged_ifaces =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();
    let iface = merged_ifaces
        .get_iface("eth0", InterfaceType::Ethernet)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();
    assert!(iface.is_absent());
    let iface = merged_ifaces
        .get_iface("eth0.10", InterfaceType::Vlan)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();
    assert!(iface.is_up());
    let iface = merged_ifaces
        .get_iface("eth1", InterfaceType::Ethernet)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();
    assert!(iface.is_up());
}

#[test]
fn test_ifaces_deny_unknonw_attribute() {
    let result = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: up
  foo: bar
",
    );
    assert!(result.is_err());
    if let Err(e) = result {
        assert!(e.to_string().contains("unknown field"));
        assert!(e.to_string().contains("foo"));
    }
}

#[test]
fn test_macsec_deny_unknown_config_field() {
    let result = serde_yaml::from_str::<Interfaces>(
        r"---
- name: macsec0
  type: macsec
  state: up
  macsec:
    encrypt: true
    base-iface: eth1
    mka-cakk: '50b71a8ef0bd5751ea76de6d6c98c03a'
    port: 0
    validation: strict
    send-sci: true
",
    );
    let err = result.unwrap_err().to_string();
    assert!(err.contains("unknown field"));
    assert!(err.contains("mka-cakk"));
}

#[test]
fn test_duplicate_iface_entry_last_wins() {
    log_capture::start();
    let ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: up
  mtu: 1400
- name: eth1
  type: ethernet
  state: up
  mtu: 1500
- name: br0
  type: ovs-bridge
  state: up
- name: br0
  type: ovs-bridge
  state: up
",
    )
    .unwrap();

    assert_eq!(ifaces.to_vec().len(), 2);
    let iface = ifaces.get_iface("eth1", InterfaceType::Ethernet).unwrap();
    assert_eq!(iface.base_iface().mtu, Some(1500));
    assert_eq!(log_capture::warn_count(), 2);
}

#[test]
fn test_untyped_iface_of_userspace_name_is_not_duplicate() {
    log_capture::start();
    let ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
- name: br0
  type: ovs-bridge
  state: up
- name: br0
  state: up
",
    )
    .unwrap();

    assert_eq!(ifaces.to_vec().len(), 2);
    assert_eq!(log_capture::warn_count(), 0);
}

#[test]
fn test_absent_iface_warns_on_ignored_props() {
    log_capture::start();
    let ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: absent
  mtu: 1500
",
    )
    .unwrap();

    let iface = ifaces.get_iface("eth1", InterfaceType::Ethernet).unwrap();
    assert_eq!(iface.base_iface().mtu, None);
    assert_eq!(log_capture::warn_count(), 1);

    log_capture::start();
    serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: absent
",
    )
    .unwrap();

    assert_eq!(log_capture::warn_count(), 0);
}

#[test]
fn test_ifaces_resolve_unknown_bond_iface() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
- name: bond99
  type: bond
  state: up
",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
- name: bond99
  link-aggregation:
    mode: balance-rr
",
    )
    .unwrap();
    let merged_iface = MergedInterfaces::new(
        desired.clone(),
        current,
        Default::default(),
        false,
    )
    .unwrap();

    let iface = merged_iface
        .get_iface("bond99", InterfaceType::Bond)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();

    if let Interface::Bond(iface) = iface {
        assert_eq!(
            iface.bond.as_ref().unwrap().mode,
            Some(BondMode::RoundRobin)
        );
    } else {
        panic!("Should be resolved to bond interface, but got {desired:?}");
    }
}

const OVS_BR0_WITH_LOCAL_PORT_CURRENT: &str = r"---
- name: br0
  type: ovs-bridge
  state: up
  bridge:
    port:
    - name: eth1
    - name: br0
- name: br0
  type: ovs-interface
  state: up
  controller: br0
- name: eth1
  type: ethernet
  state: up
  controller: br0
";

// An OVS bridge and its local port share the same name. The `bridge` section
// can only belong to the bridge.
#[test]
fn test_ifaces_resolve_unknown_iface_with_bridge_conf_to_ovs_bridge() {
    let current =
        serde_yaml::from_str::<Interfaces>(OVS_BR0_WITH_LOCAL_PORT_CURRENT)
            .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
- name: br0
  bridge:
    port:
    - name: eth1
    - name: br0
",
    )
    .unwrap();

    let merged_ifaces =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let br_iface = merged_ifaces
        .get_iface("br0", InterfaceType::OvsBridge)
        .unwrap();
    assert!(br_iface.is_desired());
    assert_eq!(
        br_iface.for_apply.as_ref().unwrap().ports(),
        Some(vec!["br0", "eth1"])
    );
    assert!(
        !merged_ifaces
            .get_iface("br0", InterfaceType::OvsInterface)
            .unwrap()
            .is_desired()
    );
}

// An untyped interface only setting the state refers to the bridge, as it did
// before the local port was added.
#[test]
fn test_ifaces_resolve_unknown_state_only_iface_to_ovs_bridge() {
    for (desired_yaml, expected_state) in [
        ("- name: br0", InterfaceState::Up),
        ("- name: br0\n  state: up", InterfaceState::Up),
        ("- name: br0\n  state: down", InterfaceState::Down),
    ] {
        let current =
            serde_yaml::from_str::<Interfaces>(OVS_BR0_WITH_LOCAL_PORT_CURRENT)
                .unwrap();
        let desired = serde_yaml::from_str::<Interfaces>(desired_yaml).unwrap();

        let merged_ifaces =
            MergedInterfaces::new(desired, current, Default::default(), false)
                .unwrap();

        let br_iface = merged_ifaces
            .get_iface("br0", InterfaceType::OvsBridge)
            .unwrap();
        assert!(br_iface.is_desired());
        assert_eq!(
            br_iface.for_apply.as_ref().unwrap().base_iface().state,
            expected_state
        );
        let local_port = merged_ifaces
            .get_iface("br0", InterfaceType::OvsInterface)
            .unwrap();
        assert!(!local_port.is_desired());
        assert!(local_port.for_apply.is_none());
    }
}

// An untyped interface with properties valid for both the OVS bridge and its
// local port refers to the bridge, as it did before the local port was added.
#[test]
fn test_ifaces_resolve_unknown_iface_with_props_to_ovs_bridge() {
    for (desired_yaml, expected_description, expected_profile_name) in [
        (
            r"---
- name: br0
  ovs-db:
    external_ids:
      foo: abc
",
            None,
            None,
        ),
        (
            r"---
- name: br0
  state: up
  description: test bridge
  profile-name: br0-profile
  ovs-db:
    external_ids:
      foo: abc
    other_config:
      in-band-queue: 99
",
            Some("test bridge"),
            Some("br0-profile"),
        ),
    ] {
        let current =
            serde_yaml::from_str::<Interfaces>(OVS_BR0_WITH_LOCAL_PORT_CURRENT)
                .unwrap();
        let desired = serde_yaml::from_str::<Interfaces>(desired_yaml).unwrap();

        let merged_ifaces =
            MergedInterfaces::new(desired, current, Default::default(), false)
                .unwrap();

        let br_iface = merged_ifaces
            .get_iface("br0", InterfaceType::OvsBridge)
            .unwrap();
        assert!(br_iface.is_desired());
        let br_base = br_iface.for_apply.as_ref().unwrap().base_iface();
        assert_eq!(
            br_base.ovsdb.as_ref().unwrap().get_external_ids(),
            HashMap::from([("foo", "abc")])
        );
        assert_eq!(br_base.description.as_deref(), expected_description);
        assert_eq!(br_base.profile_name.as_deref(), expected_profile_name);
        let local_port = merged_ifaces
            .get_iface("br0", InterfaceType::OvsInterface)
            .unwrap();
        assert!(!local_port.is_desired());
        assert!(local_port.for_apply.is_none());
    }
}

fn assert_resolve_unknown_iface_is_ambiguous(
    current_yaml: &str,
    desired_yaml: &str,
) {
    let current = serde_yaml::from_str::<Interfaces>(current_yaml).unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(desired_yaml).unwrap();

    let result =
        MergedInterfaces::new(desired, current, Default::default(), false);

    let e = result.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    assert!(
        e.msg()
            .contains("Found 2+ interface matching desired unknown type")
    );
}

// An untyped interface with properties not supported by OVS bridges also
// refers to the bridge, which ignores them as before the local port was added.
// They are not applied to the local port.
#[test]
fn test_ifaces_resolve_unknown_iface_with_port_props_to_ovs_bridge() {
    for desired_yaml in [
        "- name: br0\n  mtu: 1500",
        "- name: br0\n  state: up\n  ipv4:\n    enabled: false",
        "- name: br0\n  mtu: 1500\n  ovs-db:\n    external_ids:\n      foo: \
         abc",
        "- name: br0\n  description: test bridge\n  ipv6:\n    enabled: false",
    ] {
        let current =
            serde_yaml::from_str::<Interfaces>(OVS_BR0_WITH_LOCAL_PORT_CURRENT)
                .unwrap();
        let desired = serde_yaml::from_str::<Interfaces>(desired_yaml).unwrap();

        let merged_ifaces =
            MergedInterfaces::new(desired, current, Default::default(), false)
                .unwrap();

        let br_iface = merged_ifaces
            .get_iface("br0", InterfaceType::OvsBridge)
            .unwrap();
        assert!(br_iface.is_desired());
        let br_base = br_iface.for_apply.as_ref().unwrap().base_iface();
        assert!(br_base.mtu.is_none());
        assert!(br_base.ipv4.is_none());
        assert!(br_base.ipv6.is_none());
        let local_port = merged_ifaces
            .get_iface("br0", InterfaceType::OvsInterface)
            .unwrap();
        assert!(!local_port.is_desired());
        assert!(local_port.for_apply.is_none());
    }
}

// OVS bridges reject the MAC address. An untyped interface setting it is not
// applied to the local port instead.
#[test]
fn test_ifaces_resolve_unknown_iface_with_mac_to_ovs_bridge() {
    let current =
        serde_yaml::from_str::<Interfaces>(OVS_BR0_WITH_LOCAL_PORT_CURRENT)
            .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        "- name: br0\n  mac-address: 00:11:22:33:44:55",
    )
    .unwrap();

    let result =
        MergedInterfaces::new(desired, current, Default::default(), false);

    let e = result.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    assert!(e.msg().contains("OVS Bridge br0 can not hold MAC address"));
}

#[test]
fn test_ifaces_resolve_unknown_state_only_iface_without_local_port() {
    assert_resolve_unknown_iface_is_ambiguous(
        r"---
- name: br0
  type: ovs-bridge
  state: up
  bridge:
    port:
    - name: eth1
- name: br1
  type: ovs-bridge
  state: up
  bridge:
    port:
    - name: br0
- name: br0
  type: ovs-interface
  state: up
  controller: br1
- name: eth1
  type: ethernet
  state: up
  controller: br0
",
        "- name: br0\n  state: up",
    );
}

#[test]
fn test_ifaces_resolve_unknown_state_only_iface_with_desired_ovs_bridge() {
    assert_resolve_unknown_iface_is_ambiguous(
        OVS_BR0_WITH_LOCAL_PORT_CURRENT,
        r"---
- name: br0
  type: ovs-bridge
  state: up
  bridge:
    port:
    - name: eth1
    - name: br0
- name: br0
  state: up
",
    );
}

// The untyped interface must not silently override the OVS bridge already
// in the desired state
#[test]
fn test_ifaces_resolve_unknown_iface_with_bridge_conf_and_desired_ovs_bridge() {
    assert_resolve_unknown_iface_is_ambiguous(
        OVS_BR0_WITH_LOCAL_PORT_CURRENT,
        r"---
- name: br0
  type: ovs-bridge
  state: up
  bridge:
    port:
    - name: eth1
    - name: br0
- name: br0
  bridge:
    port:
    - name: br0
",
    );
}

#[test]
fn test_ifaces_resolve_unknown_absent_iface_with_local_port() {
    let current =
        serde_yaml::from_str::<Interfaces>(OVS_BR0_WITH_LOCAL_PORT_CURRENT)
            .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
- name: br0
  state: absent
",
    )
    .unwrap();

    let merged_ifaces =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    for iface_type in [InterfaceType::OvsBridge, InterfaceType::OvsInterface] {
        assert!(
            merged_ifaces
                .get_iface("br0", iface_type)
                .unwrap()
                .for_apply
                .as_ref()
                .unwrap()
                .is_absent()
        );
    }
}

#[test]
fn test_ifaces_ignore_iface_in_desire() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: up
- name: br0
  type: ovs-bridge
  state: up
",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: ignore
- name: br0
  type: ovs-bridge
  state: ignore
",
    )
    .unwrap();

    let merged_ifaces =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let mut ignored_ifaces = merged_ifaces.ignored_ifaces;
    ignored_ifaces.sort_unstable();

    assert_eq!(
        ignored_ifaces[0],
        ("br0".to_string(), InterfaceType::OvsBridge)
    );
    assert_eq!(
        ignored_ifaces[1],
        ("eth1".to_string(), InterfaceType::Ethernet)
    );
}

#[test]
fn test_ifaces_iface_in_unknown_state() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
  - name: eth2
    type: ethernet
    state: up",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
  - name: eth2
    type: ethernet
    state: unknown",
    )
    .unwrap();

    let merged_ifaces = MergedInterfaces::new(
        desired,
        current,
        crate::NetworkStateMode::Apply,
        false,
    )
    .unwrap();

    assert!(
        merged_ifaces
            .get_iface("eth1", InterfaceType::Ethernet)
            .unwrap()
            .for_apply
            .is_some(),
        "eth1 should have for apply value"
    );
    assert!(
        merged_ifaces
            .get_iface("eth2", InterfaceType::Ethernet)
            .unwrap()
            .for_apply
            .is_none(),
        "eth2 should be purged"
    );
}

#[test]
fn test_ifaces_ignore_iface_in_current() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: ignore
- name: br0
  type: ovs-bridge
  state: up
",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
- name: br0
  type: ovs-bridge
  state: ignore
",
    )
    .unwrap();
    let merged_ifaces =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let mut ignored_ifaces = merged_ifaces.ignored_ifaces;
    ignored_ifaces.sort_unstable();

    assert_eq!(
        ignored_ifaces[0],
        ("br0".to_string(), InterfaceType::OvsBridge)
    );
    assert_eq!(
        ignored_ifaces[1],
        ("eth1".to_string(), InterfaceType::Ethernet)
    );
}

#[test]
fn test_ifaces_ignore_iface_in_current_but_desired() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: ignore
- name: eth2
  type: ethernet
  state: up
- name: br0
  type: ovs-bridge
  state: up
",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: down
- name: eth2
  type: ethernet
  state: ignore
- name: br0
  type: ovs-bridge
  state: ignore
",
    )
    .unwrap();
    let merged_ifaces =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let mut ignored_ifaces = merged_ifaces.ignored_ifaces;
    ignored_ifaces.sort_unstable();

    assert_eq!(ignored_ifaces.len(), 2);
    assert_eq!(
        ignored_ifaces[0],
        ("br0".to_string(), InterfaceType::OvsBridge)
    );
    assert_eq!(
        ignored_ifaces[1],
        ("eth2".to_string(), InterfaceType::Ethernet)
    );
}

#[test]
fn test_ifaces_ignore_kernel_iface_sharing_name_with_desired_user_iface() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
- name: br0
  type: ovs-bridge
  state: up
  bridge:
    port:
    - name: eth1
    - name: br0
- name: br0
  type: ovs-interface
  state: ignore
  controller: br0
- name: eth1
  type: ethernet
  state: up
  controller: br0
",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
- name: br0
  type: ovs-bridge
  state: up
  bridge:
    port:
    - name: eth1
",
    )
    .unwrap();
    let merged_ifaces =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    assert_eq!(
        merged_ifaces.ignored_ifaces,
        vec![("br0".to_string(), InterfaceType::OvsInterface)]
    );
    assert!(
        merged_ifaces
            .get_iface("br0", InterfaceType::OvsInterface)
            .is_none()
    );
    let br_iface = merged_ifaces
        .get_iface("br0", InterfaceType::OvsBridge)
        .unwrap();
    assert!(br_iface.is_desired());
    assert_eq!(
        br_iface.for_apply.as_ref().unwrap().ports(),
        Some(vec!["eth1"])
    );
}

#[test]
fn test_ifaces_iter() {
    let ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: ignore
- name: br0
  type: ovs-bridge
  state: up
",
    )
    .unwrap();
    let ifaces_vec: Vec<&Interface> = ifaces.iter().collect();
    assert_eq!(ifaces_vec.len(), 2);
}

#[test]
fn test_ifaces_iter_mut() {
    let mut ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: ignore
- name: br0
  type: ovs-bridge
  state: up
",
    )
    .unwrap();
    for iface in ifaces.iter_mut() {
        iface.base_iface_mut().mtu = Some(1280);
    }
    let ifaces_vec: Vec<&Interface> = ifaces.iter().collect();
    assert_eq!(ifaces_vec.len(), 2);
    assert_eq!(ifaces_vec[0].base_iface().mtu, Some(1280));
    assert_eq!(ifaces_vec[1].base_iface().mtu, Some(1280));
}

#[test]
fn test_unknown_iface_type() {
    assert_eq!(
        InterfaceType::Other("foo_type".to_string()).to_string(),
        "foo_type"
    );
    assert_eq!(
        serde_yaml::to_string(&InterfaceType::Other("foo_type".to_string()))
            .unwrap(),
        "foo_type\n"
    );
}

#[test]
fn test_hsr_mac_sync_no_mac_addresses_defined() {
    let cur_ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
    mac-address: AA:BB:CC:DD:EE:FF
  - name: eth2
    type: ethernet
    state: up
    ",
    )
    .unwrap();

    let des_ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
  - name: eth2
    type: ethernet
    state: up
  - name: hsr0
    type: hsr
    state: up
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: prp
",
    )
    .unwrap();

    let merged_ifaces = MergedInterfaces::new(
        des_ifaces,
        cur_ifaces,
        crate::NetworkStateMode::Apply,
        false,
    )
    .unwrap();

    let hsr_iface =
        merged_ifaces.get_iface("hsr0", InterfaceType::Hsr).unwrap();
    assert_eq!(
        get_mac(&hsr_iface.for_apply),
        Some("AA:BB:CC:DD:EE:FF".to_string())
    );

    let port2_iface = merged_ifaces
        .get_iface("eth2", InterfaceType::Ethernet)
        .unwrap();
    assert_eq!(
        get_mac(&port2_iface.for_apply),
        Some("AA:BB:CC:DD:EE:FF".to_string())
    );
}

#[test]
fn test_hsr_mac_sync_mac_address_defined() {
    let cur_ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
    mac-address: aa:bb:cc:dd:ee:ff
  - name: eth2
    type: ethernet
    state: up
    mac-address: bb:cc:dd:ee:ff:00
    ",
    )
    .unwrap();

    let des_ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
  - name: eth2
    type: ethernet
    state: up
  - name: hsr0
    type: hsr
    state: up
    mac-address: bb:cc:ee:ff:00:11
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: prp
",
    )
    .unwrap();

    let merged_ifaces = MergedInterfaces::new(
        des_ifaces,
        cur_ifaces,
        crate::NetworkStateMode::Apply,
        false,
    )
    .unwrap();

    let hsr_iface =
        merged_ifaces.get_iface("hsr0", InterfaceType::Hsr).unwrap();
    assert_eq!(
        hsr_iface
            .for_apply
            .as_ref()
            .unwrap()
            .base_iface()
            .mac_address,
        Some("BB:CC:EE:FF:00:11".to_string())
    );

    let port1_iface = merged_ifaces
        .get_iface("eth1", InterfaceType::Ethernet)
        .unwrap();
    assert_eq!(
        get_mac(&port1_iface.for_apply),
        Some("BB:CC:EE:FF:00:11".to_string())
    );

    let port2_iface = merged_ifaces
        .get_iface("eth2", InterfaceType::Ethernet)
        .unwrap();
    assert_eq!(
        get_mac(&port2_iface.for_apply),
        Some("BB:CC:EE:FF:00:11".to_string())
    );
}

#[test]
fn test_hsr_conflicting_desired_port_macs() {
    let current = Interfaces::new();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
    mac-address: 00:23:45:67:89:1a
    ipv4:
      enabled: false
    ipv6:
      enabled: false
  - name: eth2
    type: ethernet
    state: up
    mac-address: 00:23:45:67:89:1b
    ipv4:
      enabled: false
    ipv6:
      enabled: false
  - name: hsr0
    type: hsr
    state: up
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: prp
",
    )
    .unwrap();

    let merged_err =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap_err();
    assert_eq!(merged_err.kind(), ErrorKind::InvalidArgument);
    assert!(merged_err.msg().contains("ports on interface hsr0"));
}

#[test]
fn test_hsr_both_port_desired_macs() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
  - name: eth2
    type: ethernet
    state: up
    ",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
    mac-address: 00:23:45:67:89:1b
    ipv4:
      enabled: false
    ipv6:
      enabled: false
  - name: eth2
    type: ethernet
    state: up
    mac-address: 00:23:45:67:89:1b
    ipv4:
      enabled: false
    ipv6:
      enabled: false
  - name: hsr0
    type: hsr
    state: up
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: prp
",
    )
    .unwrap();

    let merged =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let port1_iface =
        merged.get_iface("eth1", InterfaceType::Ethernet).unwrap();

    let hsr_iface = merged.get_iface("hsr0", InterfaceType::Ethernet).unwrap();

    assert_eq!(
        get_mac(&port1_iface.for_apply),
        Some("00:23:45:67:89:1B".to_string())
    );
    assert_eq!(
        get_mac(&hsr_iface.for_apply),
        Some("00:23:45:67:89:1B".to_string())
    );
}

#[test]
fn test_hsr_all_ifaces_desired_macs() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
  - name: eth2
    type: ethernet
    state: up
    ",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
    mac-address: 00:23:45:67:89:1c
    ipv4:
      enabled: false
    ipv6:
      enabled: false
  - name: eth2
    type: ethernet
    state: up
    mac-address: 00:23:45:67:89:1c
    ipv4:
      enabled: false
    ipv6:
      enabled: false
  - name: hsr0
    type: hsr
    state: up
    mac-address: 00:23:45:67:89:1c
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: prp
",
    )
    .unwrap();

    let merged =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let port1_iface =
        merged.get_iface("eth1", InterfaceType::Ethernet).unwrap();

    let hsr_iface = merged.get_iface("hsr0", InterfaceType::Ethernet).unwrap();

    assert_eq!(
        get_mac(&port1_iface.for_apply),
        Some("00:23:45:67:89:1C".to_string())
    );
    assert_eq!(
        get_mac(&hsr_iface.for_apply),
        Some("00:23:45:67:89:1C".to_string())
    );
}

#[test]
fn test_hsr_port2_desired_mac() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    permanent-mac-address: 00:23:45:67:89:1c
    state: up
  - name: eth2
    type: ethernet
    state: up
    ",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
    ipv4:
      enabled: false
    ipv6:
      enabled: false
  - name: eth2
    type: ethernet
    state: up
    mac-address: aa:bb:cc:dd:ee:ff
    ipv4:
      enabled: false
    ipv6:
      enabled: false
  - name: hsr0
    type: hsr
    state: up
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: prp
",
    )
    .unwrap();

    let merged =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let port1_iface =
        merged.get_iface("eth1", InterfaceType::Ethernet).unwrap();

    let hsr_iface = merged.get_iface("hsr0", InterfaceType::Ethernet).unwrap();

    assert_eq!(
        get_mac(&port1_iface.for_apply),
        Some("AA:BB:CC:DD:EE:FF".to_string())
    );
    assert_eq!(
        get_mac(&hsr_iface.for_apply),
        Some("AA:BB:CC:DD:EE:FF".to_string())
    );
}

#[test]
fn test_hsr_all_ifaces_only_permanent_mac() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    permanent-mac-address: aa:bb:cc:dd:ee:ff
    state: up
  - name: eth2
    type: ethernet
    permanent-mac-address: 11:22:33:44:55:66
    state: up
    ",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    state: up
  - name: eth2
    type: ethernet
    state: up
  - name: hsr0
    type: hsr
    state: up
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: prp
",
    )
    .unwrap();

    let merged =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let port1_iface =
        merged.get_iface("eth1", InterfaceType::Ethernet).unwrap();
    let port2_iface =
        merged.get_iface("eth2", InterfaceType::Ethernet).unwrap();
    let hsr_iface = merged.get_iface("hsr0", InterfaceType::Ethernet).unwrap();

    assert_eq!(
        get_mac(&port1_iface.for_apply),
        Some("AA:BB:CC:DD:EE:FF".to_string())
    );
    assert_eq!(
        get_mac(&port2_iface.for_apply),
        Some("AA:BB:CC:DD:EE:FF".to_string())
    );
    assert_eq!(
        get_mac(&hsr_iface.for_apply),
        Some("AA:BB:CC:DD:EE:FF".to_string())
    );
}

#[test]
fn test_hsr_v1_protocol() {
    let current = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: eth1
    type: ethernet
    permanent-mac-address: aa:bb:cc:dd:ee:ff
    state: up
  - name: eth2
    type: ethernet
    permanent-mac-address: 11:22:33:44:55:66
    state: up
  - name: hsr0
    type: hsr
    state: up
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: hsr
    ",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
  - name: hsr0
    type: hsr
    state: up
    hsr:
      port1: eth1
      port2: eth2
      multicast-spec: 40
      protocol: hsr-2012
",
    )
    .unwrap();

    let merged =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let current_if = merged
        .get_iface("hsr0", InterfaceType::Hsr)
        .unwrap()
        .current
        .as_ref()
        .unwrap();
    if let Interface::Hsr(iface) = current_if {
        assert_eq!(iface.hsr.as_ref().unwrap().protocol, HsrProtocol::Hsr);
    } else {
        panic!("Should be resolved to hsr interface, but got {current_if:?}");
    }

    let merged_if = merged
        .get_iface("hsr0", InterfaceType::Hsr)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();
    if let Interface::Hsr(iface) = merged_if {
        assert_eq!(iface.hsr.as_ref().unwrap().protocol, HsrProtocol::Hsr2012);
    } else {
        panic!("Should be resolved to hsr interface, but got {merged_if:?}");
    }
}

#[test]
fn test_sort_ovs_bridge_with_same_name() {
    let ifaces_1 = serde_yaml::from_str::<Interfaces>(
        r"---
          - name: br-ex
            type: ovs-bridge
            state: up
          - name: br-ex
            type: ovs-interface
            state: up",
    )
    .unwrap();
    let ifaces_2 = serde_yaml::from_str::<Interfaces>(
        r"---
          - name: br-ex
            type: ovs-interface
            state: up
          - name: br-ex
            type: ovs-bridge
            state: up",
    )
    .unwrap();

    let sorted_ifaces_1 = ifaces_1.to_vec();
    let sorted_ifaces_2 = ifaces_2.to_vec();
    assert_eq!(sorted_ifaces_1, sorted_ifaces_2);

    assert_eq!(sorted_ifaces_1[0].name(), "br-ex");
    assert_eq!(sorted_ifaces_1[0].iface_type(), InterfaceType::OvsBridge);
    assert_eq!(sorted_ifaces_1[1].name(), "br-ex");
    assert_eq!(sorted_ifaces_1[1].iface_type(), InterfaceType::OvsInterface);
}

#[test]
fn test_error_when_merge_two_different_type_ifaces() {
    let desired = serde_yaml::from_str::<Interface>(
        r"---
        name: gretap0
        type: ethernet
        state: up
        ethernet: {}
        ",
    )
    .unwrap();
    let current = serde_yaml::from_str::<Interface>(
        r"---
        name: gretap0
        type: ip-tunnel
        state: up
        ip-tunnel: {}
        ",
    )
    .unwrap();

    let error = MergedInterface::new(Some(desired), Some(current)).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(error.msg().contains("different interface type"));
}

fn gen_sriov_current_ifaces_with_mac() -> Interfaces {
    let mut current = serde_yaml::from_str::<Interfaces>(
        r"---
        - name: eth1
          type: ethernet
          state: up
          ethernet:
            sr-iov:
              total-vfs: 2
              vfs:
              - id: 0
                mac-address: '00:11:22:33:44:55'
              - id: 1
                mac-address: '00:11:22:33:44:66'
        - name: eth1v0
          type: ethernet
          state: up
          mac-address: '00:11:22:33:44:55'
        - name: eth1v1
          type: ethernet
          state: up
          mac-address: '00:11:22:33:44:66'
        ",
    )
    .unwrap();
    let Some(Interface::Ethernet(eth)) = current.kernel_ifaces.get_mut("eth1")
    else {
        panic!("eth1 not found or not Ethernet");
    };
    for vf in eth
        .ethernet
        .as_mut()
        .expect("ethernet config")
        .sr_iov
        .as_mut()
        .expect("sr-iov config")
        .vfs
        .as_mut()
        .expect("vfs list")
    {
        vf.iface_name = format!("eth1v{}", vf.id);
    }
    current
}

#[test]
fn test_copy_mac_from_sriov_vf() {
    let current = gen_sriov_current_ifaces_with_mac();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
        - name: bond0
          type: bond
          state: up
          copy-mac-from: sriov:eth1:0
          link-aggregation:
            mode: balance-rr
            port:
            - eth1v0
        ",
    )
    .unwrap();

    let merged =
        MergedInterfaces::new(desired, current, Default::default(), false)
            .unwrap();

    let bond = merged.kernel_ifaces.get("bond0").unwrap();
    let mac = bond
        .for_apply
        .as_ref()
        .unwrap()
        .base_iface()
        .mac_address
        .as_deref();
    assert_eq!(mac, Some("00:11:22:33:44:55"));
}

#[test]
fn test_copy_mac_from_sriov_vf_invalid() {
    let current = gen_sriov_current_ifaces_with_mac();
    let desired = serde_yaml::from_str::<Interfaces>(
        r"---
        - name: bond0
          type: bond
          state: up
          copy-mac-from: sriov:eth1:5
          link-aggregation:
            mode: balance-rr
            port:
            - eth1v0
        ",
    )
    .unwrap();

    let result =
        MergedInterfaces::new(desired, current, Default::default(), false);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidArgument);
    assert!(err.msg().contains("sriov:eth1:5"));
}
