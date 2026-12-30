// SPDX-License-Identifier: Apache-2.0

#[test]
#[cfg(feature = "gen_conf")]
fn test_gen_conf_ipvlan_keyfile_includes_ipvlan_section() {
    let state: crate::NetworkState = serde_yaml::from_str(
        r"---
interfaces:
- name: eth1
  type: ethernet
  state: up
- name: ipvlan0
  type: ipvlan
  state: up
  ipvlan:
    base-iface: eth1
    mode: l2
    private: true
",
    )
    .unwrap();

    let configs = state.gen_conf().unwrap();
    let (_, keyfile) = configs["NetworkManager"]
        .iter()
        .find(|(name, _)| name == "ipvlan0.nmconnection")
        .unwrap();

    assert!(
        keyfile.contains("[ipvlan]\nmode=1\nparent=eth1\nprivate=true\n"),
        "missing or wrong [ipvlan] section in {keyfile}"
    );
}
