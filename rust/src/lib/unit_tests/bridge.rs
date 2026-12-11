// SPDX-License-Identifier: Apache-2.0

use crate::{
    BridgePortTrunkTag, BridgePortVlanRange, ErrorKind, Interface,
    InterfaceType, Interfaces, LinuxBridgeInterface,
    LinuxBridgeMulticastRouterType, MergedInterface, MergedInterfaces,
    NetworkState,
};

#[test]
fn test_linux_bridge_ignore_port() {
    let des_ifaces: Interfaces = serde_yaml::from_str(
        r"---
- name: eth1
  type: ethernet
  state: ignore
- name: eth2
  type: ethernet
- name: br0
  type: linux-bridge
  state: up
  bridge:
    port:
    - name: eth2
",
    )
    .unwrap();
    let cur_ifaces: Interfaces = serde_yaml::from_str(
        r"---
- name: eth1
  type: ethernet
  state: up
- name: eth2
  type: ethernet
  state: up
- name: br0
  type: linux-bridge
  state: up
  bridge:
    port:
    - name: eth1
    - name: eth2
",
    )
    .unwrap();

    let merged_ifaces = MergedInterfaces::new(
        des_ifaces,
        cur_ifaces,
        Default::default(),
        false,
    )
    .unwrap();

    let ignored_ifaces = merged_ifaces.ignored_ifaces.as_slice();

    assert_eq!(
        ignored_ifaces,
        vec![("eth1".to_string(), InterfaceType::Ethernet)].as_slice()
    );
    let merged_iface = merged_ifaces
        .get_iface("br0", InterfaceType::Ethernet)
        .unwrap();

    let des_iface = merged_iface.desired.as_ref().unwrap();
    let cur_iface = merged_iface.current.as_ref().unwrap();

    assert_eq!(des_iface.ports(), Some(vec!["eth2"]));
    assert_eq!(cur_iface.ports(), Some(vec!["eth2"]));

    assert!(
        merged_ifaces
            .get_iface("eth1", InterfaceType::Ethernet)
            .is_none()
    );
}

#[test]
fn test_linux_bridge_verify_ignore_port() {
    let des_ifaces: Interfaces = serde_yaml::from_str(
        r"---
- name: eth1
  type: ethernet
  state: ignore
- name: eth2
  type: ethernet
- name: br0
  type: linux-bridge
  state: up
  bridge:
    port:
    - name: eth2
",
    )
    .unwrap();
    let cur_ifaces: Interfaces = serde_yaml::from_str(
        r"---
- name: eth1
  type: ethernet
  state: up
- name: eth2
  type: ethernet
  state: up
- name: br0
  type: linux-bridge
  state: up
  bridge:
    port:
    - name: eth1
    - name: eth2
",
    )
    .unwrap();

    let merged_ifaces = MergedInterfaces::new(
        des_ifaces,
        cur_ifaces.clone(),
        Default::default(),
        false,
    )
    .unwrap();
    merged_ifaces.verify(&cur_ifaces).unwrap();
}

#[test]
fn test_linux_bridge_stringlized_attributes() {
    let iface: LinuxBridgeInterface = serde_yaml::from_str(
        r#"---
name: br0
type: linux-bridge
state: up
bridge:
  options:
    group-forward-mask: "300"
    group-fwd-mask: "301"
    hash-max: "302"
    mac-ageing-time: "303"
    multicast-last-member-count: "304"
    multicast-last-member-interval: "305"
    multicast-membership-interval: "306"
    multicast-querier: "1"
    multicast-querier-interval: "307"
    multicast-query-interval: "308"
    multicast-query-response-interval: "309"
    multicast-query-use-ifaddr: "yes"
    multicast-snooping: "no"
    multicast-startup-query-count: "310"
    multicast-startup-query-interval: "311"
    stp:
      enabled: "false"
      forward-delay: "16"
      hello-time: "2"
      max-age: "20"
      priority: "32768"
  port:
  - name: eth1
    neigh-suppress: "true"
    stp-hairpin-mode: "false"
    stp-path-cost: "100"
    stp-priority: "101"
    vlan:
      enable-native: "true"
      tag: "102"
      trunk-tags:
      - id: "103"
      - id-range:
          max: "1024"
          min: "105"
"#,
    )
    .unwrap();

    let br_conf = iface.bridge.unwrap();
    let port_conf = &br_conf.port.as_ref().unwrap()[0];
    let vlan_conf = port_conf.vlan.as_ref().unwrap();
    let opts = br_conf.options.as_ref().unwrap();
    let stp_opts = opts.stp.as_ref().unwrap();

    assert_eq!(port_conf.neigh_suppress, Some(true));
    assert_eq!(port_conf.stp_hairpin_mode, Some(false));
    assert_eq!(port_conf.stp_path_cost, Some(100));
    assert_eq!(port_conf.stp_priority, Some(101));
    assert_eq!(vlan_conf.enable_native, Some(true));
    assert_eq!(vlan_conf.tag, Some(102));
    assert_eq!(
        &vlan_conf.trunk_tags.as_ref().unwrap()[0],
        &BridgePortTrunkTag::Id(103)
    );
    assert_eq!(
        &vlan_conf.trunk_tags.as_ref().unwrap()[1],
        &BridgePortTrunkTag::IdRange(BridgePortVlanRange {
            max: 1024,
            min: 105
        })
    );

    assert_eq!(stp_opts.enabled, Some(false));
    assert_eq!(stp_opts.forward_delay, Some(16));
    assert_eq!(stp_opts.hello_time, Some(2));
    assert_eq!(stp_opts.max_age, Some(20));
    assert_eq!(stp_opts.priority, Some(32768));

    assert_eq!(opts.group_forward_mask, Some(300));
    assert_eq!(opts.group_fwd_mask, Some(301));
    assert_eq!(opts.hash_max, Some(302));
    assert_eq!(opts.mac_ageing_time, Some(303));
    assert_eq!(opts.multicast_last_member_count, Some(304));
    assert_eq!(opts.multicast_last_member_interval, Some(305));
    assert_eq!(opts.multicast_membership_interval, Some(306));
    assert_eq!(opts.multicast_querier, Some(true));
    assert_eq!(opts.multicast_querier_interval, Some(307));
    assert_eq!(opts.multicast_query_interval, Some(308));
    assert_eq!(opts.multicast_query_response_interval, Some(309));
    assert_eq!(opts.multicast_query_use_ifaddr, Some(true));
    assert_eq!(opts.multicast_snooping, Some(false));
    assert_eq!(opts.multicast_startup_query_count, Some(310));
    assert_eq!(opts.multicast_startup_query_interval, Some(311));
}

#[test]
fn test_linux_bridge_partial_ignored() {
    let cur_ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
- name: eth1
  type: ethernet
  state: ignore
- name: eth2
  type: ethernet
  state: ignore
- name: br0
  type: linux-bridge
  state: ignore
  bridge:
    port:
    - name: eth1
    - name: eth2
",
    )
    .unwrap();
    let des_ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
- name: br0
  type: linux-bridge
  state: up
- name: eth1
  type: ethernet
  state: up
",
    )
    .unwrap();
    let merged_ifaces = MergedInterfaces::new(
        des_ifaces,
        cur_ifaces,
        Default::default(),
        false,
    )
    .unwrap();

    let ignored_ifaces = merged_ifaces.ignored_ifaces.as_slice();

    assert_eq!(
        ignored_ifaces,
        vec![("eth2".to_string(), InterfaceType::Ethernet)].as_slice()
    );

    let merged_iface = merged_ifaces
        .get_iface("eth1", InterfaceType::Ethernet)
        .unwrap();

    let apply_iface = merged_iface.for_apply.as_ref().unwrap();

    assert_eq!(apply_iface.base_iface().controller, Some("br0".to_string()));
    assert_eq!(
        apply_iface.base_iface().controller_type,
        Some(InterfaceType::LinuxBridge)
    );
}

#[test]
fn test_linux_bridge_interger_multicast_router() {
    let iface: LinuxBridgeInterface = serde_yaml::from_str(
        r"---
name: br0
type: linux-bridge
state: up
bridge:
  options:
    multicast-router: 0
",
    )
    .unwrap();

    assert_eq!(
        iface
            .bridge
            .unwrap()
            .options
            .as_ref()
            .unwrap()
            .multicast_router,
        Some(LinuxBridgeMulticastRouterType::Disabled)
    );
}

#[test]
fn test_linux_bridge_ports() {
    let ifaces = serde_yaml::from_str::<Interfaces>(
        r"---
- name: br0
  type: linux-bridge
  state: up
  bridge:
    ports:
    - name: eth1
    - name: eth2
",
    )
    .unwrap();
    assert_eq!(ifaces.to_vec()[0].ports(), Some(vec!["eth1", "eth2"]));
}

#[test]
fn test_linux_bridge_partially_disable_vlan_filtering() {
    let current = serde_yaml::from_str::<LinuxBridgeInterface>(
        r"---
name: br0
type: linux-bridge
state: up
bridge:
  port:
    - name: eth1
      vlan:
        mode: access
        trunk-tags: []
        tag: 305
    - name: eth2
      vlan:
        mode: trunk
        trunk-tags:
        - id: 500
",
    )
    .unwrap();
    let desired = serde_yaml::from_str::<LinuxBridgeInterface>(
        r"---
name: br0
type: linux-bridge
state: up
bridge:
  port:
    - name: eth1
      vlan: {}
    - name: eth2
",
    )
    .unwrap();

    assert_eq!(desired.get_config_changed_ports(&current), vec!["eth1"])
}

#[test]
fn test_linux_bridge_disable_filtering_with_port_vlans() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        bridge:
          options:
            vlan-filtering: false
          port:
          - name: eth1
            vlan: {mode: access, tag: 100}
        ",
    )
    .unwrap();

    assert_eq!(
        desired.sanitize(true).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
}

#[test]
fn test_linux_bridge_default_pvid_with_explicit_filtering() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        bridge:
          options:
            vlan-filtering: true
            vlan-default-pvid: 100
        ",
    )
    .unwrap();

    desired.sanitize(true).unwrap();
}

#[test]
fn test_linux_bridge_vlan_trunk_tags_yaml_serilize() {
    let yml_content = r"name: br0
type: linux-bridge
state: up
bridge:
  port:
  - name: eth1
    vlan:
      mode: access
      tag: 305
      trunk-tags:
      - id: 101
      - id-range:
          min: 500
          max: 599
  - name: eth2
    vlan:
      mode: trunk
      trunk-tags:
      - id: 500
";
    let iface: LinuxBridgeInterface =
        serde_yaml::from_str(yml_content).unwrap();

    assert_eq!(serde_yaml::to_string(&iface).unwrap(), yml_content);
}

#[test]
fn test_linux_bridge_merge_port_vlan() {
    let cur_iface: Interface = serde_yaml::from_str(
        r#"---
name: br0
type: linux-bridge
state: up
bridge:
  port:
  - name: eth1
    vlan:
      enable-native: "true"
      tag: "102"
      trunk-tags:
      - id: "103"
      - id-range:
          max: "1024"
          min: "105"
  - name: eth2
    vlan:
      enable-native: "true"
      tag: "202"
      trunk-tags:
      - id: "203"
      - id-range:
          max: "2024"
          min: "1025"
"#,
    )
    .unwrap();

    let des_iface: Interface = serde_yaml::from_str(
        r"---
name: br0
type: linux-bridge
state: up
bridge:
  port:
  - name: eth1
  - name: eth2
",
    )
    .unwrap();

    let merged_iface =
        MergedInterface::new(Some(des_iface), Some(cur_iface)).unwrap();

    if let Interface::LinuxBridge(iface) = &merged_iface.merged {
        assert!(iface.has_port_vlans());
    } else {
        panic!("Expecting a LinuxBridge but got {:?}", merged_iface.merged);
    }
}

#[test]
fn test_bridge_vlan_filter_trunk_tag_without_enable_native() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            stp:
              enabled: true
          port:
            - name: eth1
              vlan:
                mode: trunk
                tag: 200
                trunk-tags:
                  - id-range:
                      min: 600
                      max: 900
                  - id-range:
                      max: 500
                      min: 400
        ",
    )
    .unwrap();

    let result = desired.sanitize(true);

    assert!(result.is_err());
    if let Err(e) = result {
        assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    }
}

#[test]
fn test_bridge_vlan_filter_trunk_tag_overlap_id_vs_range() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            stp:
              enabled: true
          port:
            - name: eth1
              vlan:
                mode: trunk
                trunk-tags:
                  - id-range:
                      min: 600
                      max: 900
                  - id: 600
        ",
    )
    .unwrap();

    let result = desired.sanitize(true);

    assert!(result.is_err());
    if let Err(e) = result {
        assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    }
}

#[test]
fn test_bridge_vlan_filter_trunk_tag_overlap_range_vs_range() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            stp:
              enabled: true
          port:
            - name: eth1
              vlan:
                mode: trunk
                trunk-tags:
                  - id-range:
                      min: 600
                      max: 900
                  - id-range:
                      min: 900
                      max: 1000
        ",
    )
    .unwrap();

    let result = desired.sanitize(true);

    assert!(result.is_err());
    if let Err(e) = result {
        assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    }
}

#[test]
fn test_bridge_vlan_filter_trunk_tag_overlap_id_vs_id() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            stp:
              enabled: true
          port:
            - name: eth1
              vlan:
                mode: trunk
                trunk-tags:
                  - id: 100
                  - id: 100
        ",
    )
    .unwrap();

    let result = desired.sanitize(true);

    assert!(result.is_err());
    if let Err(e) = result {
        assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    }
}

#[test]
fn test_bridge_vlan_filter_enable_native_with_access_mode() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            stp:
              enabled: true
          port:
            - name: eth1
              vlan:
                enable-native: true
                mode: access
        ",
    )
    .unwrap();

    let result = desired.sanitize(true);

    assert!(result.is_err());
    if let Err(e) = result {
        assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    }
}

#[test]
fn test_bridge_vlan_filter_trunk_tags_with_access_mode() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            stp:
              enabled: true
          port:
            - name: eth1
              vlan:
                mode: access
                trunk-tags:
                  - id: 100
        ",
    )
    .unwrap();

    let result = desired.sanitize(true);

    assert!(result.is_err());
    if let Err(e) = result {
        assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    }
}

#[test]
fn test_linux_bridge_rejects_ovs_native_vlan_modes() {
    for mode in ["native-tagged", "native-untagged"] {
        let mut desired: LinuxBridgeInterface = serde_yaml::from_str(&format!(
            r"
            name: br0
            type: linux-bridge
            state: up
            bridge:
              port:
                - name: eth1
                  vlan:
                    mode: {mode}
                    tag: 100
                    enable-native: true
            "
        ))
        .unwrap();

        let result = desired.sanitize(true);
        assert!(result.is_err());
        if let Err(e) = result {
            assert_eq!(e.kind(), ErrorKind::InvalidArgument);
            assert!(e.msg().contains("only supported on OVS"));
        }
    }
}

#[test]
fn test_bridge_vlan_filter_no_trunk_tags_with_trunk_mode() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            stp:
              enabled: true
          port:
            - name: eth1
              vlan:
                mode: trunk
        ",
    )
    .unwrap();

    let result = desired.sanitize(true);

    assert!(result.is_err());
    if let Err(e) = result {
        assert_eq!(e.kind(), ErrorKind::InvalidArgument);
    }
}

#[test]
fn test_bridge_validate_diff_group_forward_mask_and_group_fwd_mask() {
    let mut desired: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            group-forward-mask: 1
            group-fwd-mask: 2
        ",
    )
    .unwrap();
    let result = desired.sanitize(true);

    assert!(result.is_err());
    if let Err(e) = result {
        assert_eq!(e.kind(), ErrorKind::InvalidArgument);
        assert!(
            e.msg()
                .contains("Linux bridge br0 has different group_forward_mask:")
        );
    }
}

#[test]
fn test_bridge_sanitize_group_forward_mask_and_group_fwd_mask() {
    let mut desired_both: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            group-forward-mask: 1
            group-fwd-mask: 1
        ",
    )
    .unwrap();
    desired_both.sanitize(true).unwrap();

    let mut desired_old: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            group-forward-mask: 1
        ",
    )
    .unwrap();
    desired_old.sanitize(true).unwrap();

    let mut desired_new: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            group-fwd-mask: 1
        ",
    )
    .unwrap();
    desired_new.sanitize(true).unwrap();

    let expected: LinuxBridgeInterface = serde_yaml::from_str(
        r"
        name: br0
        type: linux-bridge
        state: up
        bridge:
          options:
            group-fwd-mask: 1
        ",
    )
    .unwrap();

    assert_eq!(desired_both, expected);
    assert_eq!(desired_old, expected);
    assert_eq!(desired_new, expected);
}

#[test]
fn test_linux_bridge_is_default_pvid_changed() {
    let des_iface: Interface = serde_yaml::from_str(
        r"---
          name: br0
          type: linux-bridge
          state: up
          bridge:
            port:
            - name: eth2
            - name: eth1",
    )
    .unwrap();
    let cur_iface: Interface = serde_yaml::from_str(
        r"---
          name: br0
          type: linux-bridge
          state: up
          bridge:
            port:
            - name: eth1
            - name: eth2
            options:
              vlan-default-pvid: 1",
    )
    .unwrap();

    let merged_iface =
        MergedInterface::new(Some(des_iface), Some(cur_iface)).unwrap();

    assert!(!merged_iface.is_default_pvid_changed())
}

#[test]
fn test_linux_bridge_ignore_extra_ports_for_verify() {
    let des_ifaces: Interfaces = serde_yaml::from_str(
        r"---
        - name: eth1
          type: ethernet
          state: up
        - name: eth2
          type: ethernet
          state: up
        - name: br0
          type: linux-bridge
          state: up
          bridge:
            allow-extra-ports: true
            port:
            - name: eth1
            - name: eth2
        ",
    )
    .unwrap();
    let pre_apply_cur_ifaces: Interfaces = serde_yaml::from_str(
        r"---
        - name: eth1
          type: ethernet
          state: up
        - name: eth2
          type: ethernet
          state: up
        - name: eth3
          type: ethernet
          state: up
        - name: br0
          type: linux-bridge
          state: up
          bridge:
            port:
            - name: eth1
            - name: eth2
            - name: eth3
        ",
    )
    .unwrap();
    let cur_ifaces: Interfaces = serde_yaml::from_str(
        r"---
        - name: eth1
          type: ethernet
          state: up
        - name: eth2
          type: ethernet
          state: up
        - name: eth3
          type: ethernet
          state: up
        - name: br0
          type: linux-bridge
          state: up
          bridge:
            port:
            - name: eth1
            - name: eth2
            - name: eth3
        ",
    )
    .unwrap();
    let merged_ifaces = MergedInterfaces::new(
        des_ifaces,
        pre_apply_cur_ifaces,
        Default::default(),
        false,
    )
    .unwrap();

    merged_ifaces.verify(&cur_ifaces).unwrap();
}

#[test]
fn test_linux_bridge_ignore_extra_ports_for_apply() {
    let des_ifaces: Interfaces = serde_yaml::from_str(
        r"---
        - name: eth1
          type: ethernet
          state: up
        - name: eth2
          type: ethernet
          state: up
        - name: br0
          type: linux-bridge
          state: up
          bridge:
            allow-extra-ports: true
            port:
            - name: eth1
            - name: eth2
        ",
    )
    .unwrap();
    let pre_apply_cur_ifaces: Interfaces = serde_yaml::from_str(
        r"---
        - name: eth1
          type: ethernet
          state: up
        - name: eth2
          type: ethernet
          state: up
        - name: eth3
          type: ethernet
          state: up
        - name: br0
          type: linux-bridge
          state: up
          bridge:
            port:
            - name: eth1
            - name: eth2
            - name: eth3
        ",
    )
    .unwrap();
    let merged_ifaces = MergedInterfaces::new(
        des_ifaces,
        pre_apply_cur_ifaces,
        Default::default(),
        false,
    )
    .unwrap();

    let for_apply_bridge = merged_ifaces
        .get_iface("br0", InterfaceType::LinuxBridge)
        .unwrap()
        .for_apply
        .as_ref()
        .unwrap();
    let for_apply_eth3 = merged_ifaces
        .get_iface("eth3", InterfaceType::Ethernet)
        .unwrap()
        .for_apply
        .as_ref();

    assert_eq!(for_apply_bridge.ports(), Some(vec!["eth1", "eth2"]));
    assert_eq!(for_apply_eth3, None);
}

#[test]
fn test_linux_bridge_neigh_suppress_merge() {
    for current_value in [false, true] {
        for desired_value in [None, Some(false), Some(true)] {
            let current = bridge_mixed_port_neigh_suppress_state(current_value);

            let current_bridge = current
                .interfaces
                .get_iface("br0", InterfaceType::LinuxBridge)
                .unwrap();

            let mut desired_bridge = current_bridge.clone();

            let Interface::LinuxBridge(bridge) = &mut desired_bridge else {
                panic!("Expected a Linux bridge");
            };

            let desired_port = bridge
                .bridge
                .as_mut()
                .unwrap()
                .port
                .as_mut()
                .unwrap()
                .iter_mut()
                .find(|p| p.name == "vxlan101")
                .unwrap();

            desired_port.neigh_suppress = desired_value;

            let merged = MergedInterface::new(
                Some(desired_bridge),
                Some(current_bridge.clone()),
            )
            .unwrap();

            let Interface::LinuxBridge(bridge) = merged.merged else {
                panic!("Expected a Linux bridge");
            };

            assert_eq!(
                bridge.get_port_conf("vxlan101").unwrap().neigh_suppress,
                desired_value.or(Some(current_value))
            );
        }
    }
}

#[test]
fn test_linux_bridge_neigh_suppress_mixed_port_types_is_changed() {
    for current_value in [false, true] {
        for desired_value in [None, Some(false), Some(true)] {
            let current = bridge_mixed_port_neigh_suppress_state(current_value);

            let property = desired_value
                .map(|v| format!("      neigh-suppress: {v}"))
                .unwrap_or_default();

            let desired: Interfaces = serde_yaml::from_str(&format!(
                r"- name: br0
  type: linux-bridge
  state: up
  bridge:
    port:
    - name: vxlan101
{property}
    - name: eth1.101
"
            ))
            .unwrap();

            let merged = MergedInterfaces::new(
                desired,
                current.interfaces,
                Default::default(),
                false,
            )
            .unwrap();

            let vxlan_iface =
                merged.get_iface("vxlan101", InterfaceType::Vxlan).unwrap();
            assert_eq!(
                vxlan_iface.is_changed(),
                desired_value.is_some_and(|v| v != current_value),
                "current={current_value}, desired={desired_value:?}"
            );

            let vlan_iface =
                merged.get_iface("eth1.101", InterfaceType::Vlan).unwrap();
            assert!(
                !vlan_iface.is_changed(),
                "current={current_value}, desired={desired_value:?}"
            );
        }
    }
}

#[test]
#[cfg(feature = "gen_conf")]
fn test_linux_bridge_neigh_suppress_gen_conf() {
    for neigh_suppress in [None, Some(false), Some(true)] {
        let property = neigh_suppress
            .map(|v| format!("      neigh-suppress: {v}"))
            .unwrap_or_default();

        let desired: NetworkState = serde_yaml::from_str(&format!(
            r"interfaces:
- name: port1
  type: ethernet
  identifier: name
- name: br0
  type: linux-bridge
  bridge:
    port:
    - name: port1
{property}
"
        ))
        .unwrap();

        let configs = desired.gen_conf().unwrap();
        let port_config = &configs["NetworkManager"]
            .iter()
            .find(|(name, _)| name == "port1.nmconnection")
            .unwrap()
            .1;

        if let Some(value) = neigh_suppress {
            assert!(port_config.contains("[bridge-port]\n"));
            assert!(
                port_config.contains(&format!("neighbor-suppress={value}\n"))
            );
        } else {
            assert!(!port_config.contains("neighbor-suppress="));
        }
    }
}

fn bridge_mixed_port_neigh_suppress_state(
    vxlan_neigh_suppress: bool,
) -> NetworkState {
    serde_yaml::from_str(&format!(
        r"interfaces:
- name: br0
  type: linux-bridge
  state: up
  bridge:
    port:
    - name: vxlan101
      neigh-suppress: {vxlan_neigh_suppress}
    - name: eth1.101
- name: vxlan101
  type: vxlan
  state: up
  controller: br0
  vxlan:
    id: 75101
    remote: 192.0.2.1
    destination-port: 4789
    learning: false
- name: eth1.101
  type: vlan
  state: up
  controller: br0
  vlan:
    base-iface: eth1
    id: 101
"
    ))
    .unwrap()
}
