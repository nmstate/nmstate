# SPDX-License-Identifier: Apache-2.0

from contextlib import contextmanager
import os
import pytest
import yaml

import libnmstate
from libnmstate.schema import Interface
from libnmstate.schema import InterfaceIP
from libnmstate.schema import InterfaceIPv4
from libnmstate.schema import InterfaceIPv6
from libnmstate.schema import InterfaceState
from libnmstate.schema import InterfaceType
from libnmstate.schema import LinuxBridge
from libnmstate.schema import MacVlan
from libnmstate.schema import MacVtap
from libnmstate.schema import OVSBridge
from libnmstate.schema import OVSInterface
from libnmstate.schema import OvsDB
from libnmstate.schema import Ovn
from libnmstate.schema import RouteRule
from libnmstate.schema import VLAN
from libnmstate.schema import VXLAN
from libnmstate.schema import Veth
from libnmstate.error import NmstateDependencyError
from libnmstate.error import NmstateValueError
from libnmstate.error import NmstateVerificationError

from .testlib import assertlib
from .testlib import cmdlib
from .testlib import iprule
from .testlib import statelib
from .testlib.bondlib import bond_interface
from .testlib.bridgelib import linux_bridge
from .testlib.dummy import dummy_interface
from .testlib.genconf import gen_conf_apply
from .testlib.iproutelib import ip_monitor_assert_stable_link_up
from .testlib.nmplugin import disable_nm_plugin
from .testlib.ovslib import Bridge
from .testlib.retry import retry_till_true_or_timeout
from .testlib.servicelib import disable_service
from .testlib.statelib import state_match
from .testlib.vlan import vlan_interface
from .testlib.yaml import load_yaml

BOND1 = "bond1"
BRIDGE0 = "br0"
BRIDGE1 = "br1"
BRIDGE2 = "br2"
PORT1 = "ovs1"
PORT2 = "ovs2"
PATCH0 = "patch0"
PATCH1 = "patch1"
VLAN_IFNAME = "eth101"
VETH1 = "test-veth1"
VETH1_PEER = "test-veth1-ep"

MAC1 = "02:FF:FF:FF:FF:01"

ETH1 = "eth1"
ETH2 = "eth2"

EMPTY_MAP = "{}"

OVS_BOND_YAML_STATE = f"""
    port:
    - name: {BOND1}
      link-aggregation:
        mode: active-backup
        port:
        - name: {ETH1}
        - name: {ETH2}
"""

RC_SUCCESS = 0
TEST_OVN_MAPPINGS_BRIDGE = "br-provider"
TEST_OVN_MAPPINGS_PHYSNET = "provider"
TEST_EXTERNAL_IDS_KEY = "akey"
TEST_EXTERNAL_IDS_VALUE = "aval"
TEST_EXTERNAL_IDS_MAPPING_KEY = "ovn-bridge-mappings"
TEST_EXTERNAL_IDS_MAPPING_VALUE = (
    f"{TEST_OVN_MAPPINGS_PHYSNET}:{TEST_OVN_MAPPINGS_BRIDGE}"
)
TEST_OTHER_CONFIG_KEY = "stats-update-interval"
TEST_OTHER_CONFIG_VALUE = "1000"
RETRY_TIMEOUT = 15


def _test_pci_path():
    return os.environ.get("TEST_PCI_PATH")


def _show_ovs_bridge(br_name):
    return next(
        iface
        for iface in statelib.show_only((br_name,))[Interface.KEY]
        if iface[Interface.TYPE] == InterfaceType.OVS_BRIDGE
    )


def _get_bridge_ports(br_state):
    return br_state[OVSBridge.CONFIG_SUBTREE][OVSBridge.PORT_SUBTREE]


def _get_bridge_port(br_state, port_name):
    return next(
        port
        for port in _get_bridge_ports(br_state)
        if port[OVSBridge.Port.NAME] == port_name
    )


def _get_bridge_port_names(br_name):
    return sorted(
        port[OVSBridge.Port.NAME]
        for port in _get_bridge_ports(_show_ovs_bridge(br_name))
    )


def _has_ovs_local_port_iface(br_name):
    return any(
        iface[Interface.TYPE] == InterfaceType.OVS_INTERFACE
        for iface in statelib.show_only((br_name,))[Interface.KEY]
    )


def _assert_ovs_local_port(br_name):
    assert br_name in _get_bridge_port_names(br_name)
    assert _has_ovs_local_port_iface(br_name)


def _assert_no_ovs_local_port(br_name):
    assert br_name not in _get_bridge_port_names(br_name)
    assert not _has_ovs_local_port_iface(br_name)


@pytest.fixture
def bridge_with_ports(port0_up):
    system_port0_name = port0_up[Interface.KEY][0][Interface.NAME]

    bridge = Bridge(BRIDGE1)
    bridge.add_system_port(system_port0_name)
    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})
    with bridge.create():
        yield bridge


@pytest.mark.tier1
def test_create_and_remove_ovs_bridge_with_min_desired_state():
    with Bridge(BRIDGE1).create():
        # assert_state_match does not works well when ovs bridge and ovs
        # interface are using the same name.
        cur_state = statelib.show_only((BRIDGE1,))
        assert len(cur_state[Interface.KEY]) == 2

    assertlib.assert_absent(BRIDGE1)


@pytest.mark.tier1
def test_create_and_save_ovs_bridge_then_remove_and_apply_again():
    desired_state = {}
    with Bridge(BRIDGE1).create():
        desired_state = statelib.show_only((BRIDGE1,))

    assertlib.assert_absent(BRIDGE1)

    libnmstate.apply(desired_state)
    desired_state[Interface.KEY][0][Interface.STATE] = InterfaceState.ABSENT
    desired_state[Interface.KEY][1][Interface.STATE] = InterfaceState.ABSENT

    libnmstate.apply(desired_state)
    assertlib.assert_absent(BRIDGE1)


def test_create_and_remove_ovs_bridge_options_specified():
    bridge = Bridge(BRIDGE1)
    bridge.set_options(
        {
            OVSBridge.Options.FAIL_MODE: "",
            OVSBridge.Options.MCAST_SNOOPING_ENABLED: False,
            OVSBridge.Options.RSTP: False,
            OVSBridge.STP_SUBTREE: {
                OVSBridge.STP.ENABLED: True,
            },
        }
    )

    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})
    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)


@pytest.mark.tier1
def test_create_and_remove_ovs_bridge_with_a_system_port(port0_up):
    bridge = Bridge(BRIDGE1)
    port0_name = port0_up[Interface.KEY][0][Interface.NAME]
    bridge.add_system_port(port0_name)

    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)

    state = statelib.show_only((port0_name,))
    assert state
    assert state[Interface.KEY][0][Interface.STATE] == InterfaceState.UP


@pytest.mark.tier1
def test_create_and_remove_ovs_bridge_with_internal_port_static_ip_and_mac():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(
        PORT1,
        mac=MAC1,
        ipv4_state={
            InterfaceIPv4.ENABLED: True,
            InterfaceIPv4.ADDRESS: [
                {
                    InterfaceIPv4.ADDRESS_IP: "192.0.2.1",
                    InterfaceIPv4.ADDRESS_PREFIX_LENGTH: 24,
                }
            ],
        },
    )

    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(PORT1)


@pytest.mark.tier1
def test_create_ovs_bridge_with_internal_port_with_copy_mac_from(eth1_up):
    eth1_mac = eth1_up[Interface.KEY][0][Interface.MAC]

    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(
        PORT1, copy_mac_from=eth1_up[Interface.KEY][0][Interface.NAME]
    )
    bridge.add_system_port(ETH1)

    with bridge.create():
        current_state = statelib.show_only((PORT1,))
        assertlib.assert_mac_address(current_state, eth1_mac)


@pytest.fixture
def ovs_bridge1_with_internal_port_same_name():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(
        BRIDGE1, ipv4_state={InterfaceIPv4.ENABLED: False}
    )

    with bridge.create() as state:
        yield state


@pytest.mark.tier1
def test_create_and_modify_ovs_bridge1_with_internal_port_same_name(
    ovs_bridge1_with_internal_port_same_name,
):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: BRIDGE1,
                Interface.TYPE: InterfaceType.OVS_INTERFACE,
                Interface.IPV4: {
                    InterfaceIPv4.ENABLED: True,
                    InterfaceIPv4.ADDRESS: [
                        {
                            InterfaceIPv4.ADDRESS_IP: "192.0.2.1",
                            InterfaceIPv4.ADDRESS_PREFIX_LENGTH: 24,
                        }
                    ],
                },
            },
            {
                Interface.NAME: BRIDGE1,
                Interface.TYPE: InterfaceType.OVS_BRIDGE,
                Interface.STATE: InterfaceState.UP,
                OVSBridge.CONFIG_SUBTREE: {
                    OVSBridge.PORT_SUBTREE: [
                        {
                            OVSBridge.Port.NAME: BRIDGE1,
                        },
                    ]
                },
            },
        ]
    }
    libnmstate.apply(desired_state)


@pytest.mark.tier1
def test_create_and_remove_ovs_bridge1_with_internal_port_same_name(
    ovs_bridge1_with_internal_port_same_name,
):
    state = statelib.show_only((BRIDGE1,))
    assert state
    assert len(state[Interface.KEY]) == 2


@pytest.mark.tier1
def test_vlan_as_ovs_bridge_port(vlan_on_eth1):
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port(vlan_on_eth1)
    with bridge.create() as state:
        assertlib.assert_state_match(state)


@pytest.mark.tier1
def test_ovs_interface_with_max_length_name():
    bridge = Bridge(BRIDGE1)
    ovs_interface_name = "ovs123456789012"
    bridge.add_internal_port(ovs_interface_name)

    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(ovs_interface_name)


def test_nm_ovs_plugin_missing():
    with disable_nm_plugin("ovs"):
        with pytest.raises(NmstateDependencyError):
            libnmstate.apply(
                {
                    Interface.KEY: [
                        {
                            Interface.NAME: BRIDGE1,
                            Interface.TYPE: InterfaceType.OVS_BRIDGE,
                            Interface.STATE: InterfaceState.UP,
                        }
                    ]
                }
            )


@pytest.fixture
def vlan_on_eth1(eth1_up):
    with vlan_interface(
        VLAN_IFNAME, 101, eth1_up[Interface.KEY][0][Interface.NAME]
    ):
        yield VLAN_IFNAME


@pytest.mark.tier1
def test_change_ovs_interface_mac():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})

    with bridge.create() as state:
        desired_state = {
            Interface.KEY: [{Interface.NAME: PORT1, Interface.MAC: MAC1}]
        }
        libnmstate.apply(desired_state)
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(PORT1)


class TestOvsLinkAggregation:
    @pytest.mark.tier1
    def test_create_and_remove_lag(self, port0_up, port1_up):
        port0_name = port0_up[Interface.KEY][0][Interface.NAME]
        port1_name = port1_up[Interface.KEY][0][Interface.NAME]

        bridge = Bridge(BRIDGE1)
        bridge.add_link_aggregation_port(BOND1, (port0_name, port1_name))

        with bridge.create() as state:
            assertlib.assert_state_match(state)

        assertlib.assert_absent(BRIDGE1)
        assertlib.assert_absent(BOND1)

    @pytest.mark.tier1
    def test_create_lag_with_ports_in_reverse_order(self, port0_up, port1_up):
        port0_name = port0_up[Interface.KEY][0][Interface.NAME]
        port1_name = port1_up[Interface.KEY][0][Interface.NAME]

        bridge = Bridge(BRIDGE1)
        bridge.add_link_aggregation_port(BOND1, (port1_name, port0_name))

        with bridge.create() as state:
            assertlib.assert_state_match(state)

        assertlib.assert_absent(BRIDGE1)
        assertlib.assert_absent(BOND1)

    @pytest.mark.tier1
    def test_add_ovs_lag_to_existing_ovs_bridge(self, port0_up, port1_up):
        with Bridge(BRIDGE1).create():
            port0_name = port0_up[Interface.KEY][0][Interface.NAME]
            port1_name = port1_up[Interface.KEY][0][Interface.NAME]
            bridge = Bridge(BRIDGE1)
            bridge.add_link_aggregation_port(BOND1, (port1_name, port0_name))
            libnmstate.apply(bridge.state)
            assertlib.assert_state_match(bridge.state)
            # The local port created with the bridge is kept
            _assert_ovs_local_port(BRIDGE1)

    @pytest.mark.tier1
    def test_add_ovs_lag_with_updelay_and_downdelay(self, port0_up, port1_up):
        port0_name = port0_up[Interface.KEY][0][Interface.NAME]
        port1_name = port1_up[Interface.KEY][0][Interface.NAME]

        bridge = Bridge(BRIDGE1)
        bridge.add_link_aggregation_port(
            BOND1,
            (port0_name, port1_name),
            mode="active-backup",
            updelay=1000,
            downdelay=1000,
        )

        with bridge.create() as state:
            assertlib.assert_state_match(state)

        assertlib.assert_absent(BRIDGE1)
        assertlib.assert_absent(BOND1)

    @pytest.mark.tier1
    def test_modify_ovs_lag_with_updelay_and_downdelay(
        self, port0_up, port1_up
    ):
        port0_name = port0_up[Interface.KEY][0][Interface.NAME]
        port1_name = port1_up[Interface.KEY][0][Interface.NAME]

        bridge = Bridge(BRIDGE1)
        bridge.add_link_aggregation_port(
            BOND1,
            (port0_name, port1_name),
            mode="active-backup",
            updelay=1000,
            downdelay=1000,
        )

        with bridge.create() as state:
            assertlib.assert_state_match(state)
            state[Interface.KEY][0][OVSBridge.CONFIG_SUBTREE][
                OVSBridge.PORT_SUBTREE
            ][0][OVSBridge.Port.LINK_AGGREGATION_SUBTREE][
                OVSBridge.Port.LinkAggregation.Options.DOWN_DELAY
            ] = 100
            state[Interface.KEY][0][OVSBridge.CONFIG_SUBTREE][
                OVSBridge.PORT_SUBTREE
            ][0][OVSBridge.Port.LINK_AGGREGATION_SUBTREE][
                OVSBridge.Port.LinkAggregation.Options.UP_DELAY
            ] = 100
            libnmstate.apply(state)
            assertlib.assert_state_match(state)

        assertlib.assert_absent(BRIDGE1)
        assertlib.assert_absent(BOND1)


# https://redhat.atlassian.net/browse/NMT-2789
#
# Regression test for the OVS based balance-slb use case described in
# https://docs.redhat.com/en/documentation/openshift_container_platform/4.22/html/installing_on_bare_metal/user-provisioned-infrastructure#enabling-OVS-balance-slb-mode_installing-bare-metal
#
# Two OVS bridges are linked by a patch port pair: br-ex holds an internal
# port (sharing the bridge name) with DHCP on IPv4 and IPv6 disabled, while
# br-phy holds a balance-slb bond over two physical NICs. Both bridges enable
# allow-extra-patch-ports. The OVN bridge-mappings and the br-int bridge from
# the reference doc are intentionally omitted; enp2s0/enp3s0 map to eth1/eth2.
@pytest.mark.tier1
def test_ovs_balance_slb_with_patch_ports(port0_up, port1_up):
    desired_state = yaml.load(
        f"""---
        interfaces:
        - name: br-ex
          type: ovs-bridge
          state: up
          bridge:
            allow-extra-patch-ports: true
            port:
            - name: br-ex
            - name: patch-ex-to-phy
          ovs-db:
            external_ids:
              bridge-uplink: patch-ex-to-phy
        - name: br-ex
          type: ovs-interface
          state: up
          mtu: 1500
          ipv4:
            enabled: true
            dhcp: true
            auto-route-metric: 48
          ipv6:
            enabled: false
            dhcp: false
            auto-route-metric: 48
        - name: br-phy
          type: ovs-bridge
          state: up
          bridge:
            allow-extra-patch-ports: true
            port:
            - name: patch-phy-to-ex
            - name: ovs-bond
              link-aggregation:
                mode: balance-slb
                port:
                - name: {ETH1}
                - name: {ETH2}
        - name: patch-ex-to-phy
          type: ovs-interface
          state: up
          patch:
            peer: patch-phy-to-ex
        - name: patch-phy-to-ex
          type: ovs-interface
          state: up
          patch:
            peer: patch-ex-to-phy
        - name: {ETH1}
          type: ethernet
          state: up
          mtu: 1500
          ipv4:
            enabled: false
          ipv6:
            enabled: false
        - name: {ETH2}
          type: ethernet
          state: up
          mtu: 1500
          ipv4:
            enabled: false
          ipv6:
            enabled: false
        """,
        Loader=yaml.SafeLoader,
    )

    try:
        libnmstate.apply(desired_state)

        # The balance-slb bond is reported back with its mode and members.
        br_phy = statelib.show_only(("br-phy",))[Interface.KEY][0]
        bond_port = None
        for port in br_phy[OVSBridge.CONFIG_SUBTREE][OVSBridge.PORT_SUBTREE]:
            if OVSBridge.Port.LINK_AGGREGATION_SUBTREE in port:
                bond_port = port
                break
        assert bond_port is not None

        lag = bond_port[OVSBridge.Port.LINK_AGGREGATION_SUBTREE]
        assert (
            lag[OVSBridge.Port.LinkAggregation.MODE]
            == OVSBridge.Port.LinkAggregation.Mode.BALANCE_SLB
        )
        lag_ports = {
            member[OVSBridge.Port.LinkAggregation.Port.NAME]
            for member in lag[OVSBridge.Port.LinkAggregation.PORT_SUBTREE]
        }
        assert lag_ports == {ETH1, ETH2}

        # with IPv6 disabled the auto-route-metric must be ignored
        # https://redhat.atlassian.net/browse/RHEL-250308
        ovs_iface = statelib.show_only(("br-ex",))[Interface.KEY][0]
        ipv6_state = ovs_iface[Interface.IPV6]
        assert ipv6_state[InterfaceIP.ENABLED] is False
        assert InterfaceIP.AUTO_ROUTE_METRIC not in ipv6_state

        # The patch port pair links the two bridges together.
        patch_ex = statelib.show_only(("patch-ex-to-phy",))[Interface.KEY][0]
        assert (
            patch_ex[OVSInterface.PATCH_CONFIG_SUBTREE][
                OVSInterface.Patch.PEER
            ]
            == "patch-phy-to-ex"
        )
        patch_phy = statelib.show_only(("patch-phy-to-ex",))[Interface.KEY][0]
        assert (
            patch_phy[OVSInterface.PATCH_CONFIG_SUBTREE][
                OVSInterface.Patch.PEER
            ]
            == "patch-ex-to-phy"
        )
    finally:
        libnmstate.apply(
            yaml.load(
                """---
                interfaces:
                - name: br-ex
                  type: ovs-bridge
                  state: absent
                - name: br-phy
                  type: ovs-bridge
                  state: absent
                - name: patch-ex-to-phy
                  type: ovs-interface
                  state: absent
                - name: patch-phy-to-ex
                  type: ovs-interface
                  state: absent
                """,
                Loader=yaml.SafeLoader,
            )
        )

    assertlib.assert_absent("br-ex")
    assertlib.assert_absent("br-phy")
    assertlib.assert_absent("patch-ex-to-phy")
    assertlib.assert_absent("patch-phy-to-ex")


@pytest.mark.tier1
@pytest.mark.parametrize(
    "vlan_mode",
    [
        OVSBridge.Port.Vlan.Mode.NATIVE_TAGGED,
        OVSBridge.Port.Vlan.Mode.NATIVE_UNTAGGED,
    ],
    ids=["native-tagged", "native-untagged"],
)
def test_ovs_vlan_native_modes(vlan_mode):
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})
    bridge.set_port_option(
        PORT1,
        {
            OVSBridge.Port.NAME: PORT1,
            OVSBridge.Port.VLAN_SUBTREE: {
                OVSBridge.Port.Vlan.MODE: vlan_mode,
                OVSBridge.Port.Vlan.TAG: 100,
                OVSBridge.Port.Vlan.ENABLE_NATIVE: True,
                OVSBridge.Port.Vlan.TRUNK_TAGS: [
                    {OVSBridge.Port.Vlan.TrunkTags.ID: 200},
                    {OVSBridge.Port.Vlan.TrunkTags.ID: 300},
                ],
            },
        },
    )
    with bridge.create() as state:
        assertlib.assert_state_match(state)
        assert (
            cmdlib.exec_cmd(
                ["ovs-vsctl", "get", "Port", PORT1, "vlan_mode"],
                check=True,
            )[1]
            .strip()
            .strip('"')
            == vlan_mode
        )
        assert (
            cmdlib.exec_cmd(
                ["ovs-vsctl", "get", "Port", PORT1, "tag"], check=True
            )[1].strip()
            == "100"
        )
        assert (
            cmdlib.exec_cmd(
                ["ovs-vsctl", "get", "Port", PORT1, "trunks"], check=True
            )[1]
            .strip()
            .replace(" ", "")
            == "[200,300]"
        )
        shown = _show_ovs_bridge(BRIDGE1)
        port_state = _get_bridge_port(shown, PORT1)
        vlan_state = port_state[OVSBridge.Port.VLAN_SUBTREE]
        assert vlan_state[OVSBridge.Port.Vlan.MODE] == vlan_mode
        assert vlan_state[OVSBridge.Port.Vlan.TAG] == 100
        assert vlan_state[OVSBridge.Port.Vlan.ENABLE_NATIVE] is True


@pytest.mark.tier1
def test_ovs_vlan_access_tag():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})
    bridge.set_port_option(
        PORT1,
        {
            OVSBridge.Port.NAME: PORT1,
            OVSBridge.Port.VLAN_SUBTREE: {
                OVSBridge.Port.Vlan.MODE: OVSBridge.Port.Vlan.Mode.ACCESS,
                OVSBridge.Port.Vlan.TAG: 2,
            },
        },
    )
    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(PORT1)


@pytest.fixture
def bridge_port_with_trunks():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})
    bridge.set_port_option(
        PORT1,
        {
            OVSBridge.Port.NAME: PORT1,
            OVSBridge.Port.VLAN_SUBTREE: {
                OVSBridge.Port.Vlan.MODE: OVSBridge.Port.Vlan.Mode.TRUNK,
                OVSBridge.Port.Vlan.TAG: 0,
                OVSBridge.Port.Vlan.TRUNK_TAGS: [
                    {OVSBridge.Port.Vlan.TrunkTags.ID: 10},
                    {OVSBridge.Port.Vlan.TrunkTags.ID: 20},
                    {
                        OVSBridge.Port.Vlan.TrunkTags.ID_RANGE: {
                            OVSBridge.Port.Vlan.TrunkTags.MIN_RANGE: 30,
                            OVSBridge.Port.Vlan.TrunkTags.MAX_RANGE: 40,
                        }
                    },
                ],
            },
        },
    )
    with bridge.create() as state:
        yield state
    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(PORT1)


@pytest.mark.tier1
def test_ovs_vlan_trunks(bridge_port_with_trunks):
    assertlib.assert_state_match(bridge_port_with_trunks)


@pytest.mark.tier1
def test_remove_ovs_vlan_trunks(bridge_port_with_trunks):
    br1_state = _show_ovs_bridge(BRIDGE1)
    port_state = _get_bridge_port(br1_state, PORT1)
    trunks = port_state[OVSBridge.Port.VLAN_SUBTREE][
        OVSBridge.Port.Vlan.TRUNK_TAGS
    ]
    assert len(trunks) == 3

    bridge_config = bridge_port_with_trunks[Interface.KEY][0][
        OVSBridge.CONFIG_SUBTREE
    ]
    port_config = bridge_config[OVSBridge.PORT_SUBTREE][0]
    port_config.update(
        {
            OVSBridge.Port.VLAN_SUBTREE: {
                OVSBridge.Port.Vlan.MODE: OVSBridge.Port.Vlan.Mode.TRUNK,
                OVSBridge.Port.Vlan.TAG: 0,
                OVSBridge.Port.Vlan.TRUNK_TAGS: [],
            }
        }
    )
    libnmstate.apply(bridge_port_with_trunks)
    assertlib.assert_state(bridge_port_with_trunks)

    br1_state = _show_ovs_bridge(BRIDGE1)
    port_state = _get_bridge_port(br1_state, PORT1)
    trunks = port_state[OVSBridge.Port.VLAN_SUBTREE][
        OVSBridge.Port.Vlan.TRUNK_TAGS
    ]
    assert len(trunks) == 0


def test_add_invalid_port_ip_config(eth1_up):
    desired_state = eth1_up
    desired_state[Interface.KEY][0][Interface.IPV4][InterfaceIP.ENABLED] = True
    desired_state[Interface.KEY][0][Interface.IPV4][InterfaceIP.DHCP] = True
    with pytest.raises(NmstateValueError):
        bridge = Bridge(name=BRIDGE1)
        bridge.add_system_port("eth1")
        with bridge.create() as state:
            desired_state[Interface.KEY].append(state[Interface.KEY][0])
            libnmstate.apply(desired_state)


def test_ovsdb_new_bridge_with_external_id():
    bridge = Bridge(BRIDGE1)
    bridge.set_ovs_db({OvsDB.EXTERNAL_IDS: {"foo": "abc", "bak": 1}})
    bridge.add_internal_port(
        PORT1,
        ipv4_state={InterfaceIPv4.ENABLED: False},
        ovs_db={OvsDB.EXTERNAL_IDS: {"foo": "abcd", "bak": 2}},
    )
    with bridge.create() as state:
        assertlib.assert_state_match(state)
        new_state = statelib.show_only((PORT1,))
        # The newly created OVS internal interface should not hold
        # NM created external IDS.
        assert (
            "NM.connection.uuid"
            not in new_state[Interface.KEY][0][OvsDB.OVS_DB_SUBTREE][
                OvsDB.EXTERNAL_IDS
            ]
        )


def test_ovsdb_set_external_ids_for_ovs_system_interface(bridge_with_ports):
    system_port_name = "eth1"
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: system_port_name,
                OvsDB.OVS_DB_SUBTREE: {OvsDB.EXTERNAL_IDS: {"foo": 1000}},
            }
        ]
    }
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


def test_ovsdb_set_external_ids_for_existing_bridge(bridge_with_ports):
    bridge = bridge_with_ports
    bridge.set_ovs_db({OvsDB.EXTERNAL_IDS: {"foo": "abc", "bak": 1}})
    bridge.add_internal_port(
        PORT2,
        ipv4_state={InterfaceIPv4.ENABLED: False},
        ovs_db={OvsDB.EXTERNAL_IDS: {"foo": "abcd", "bak": 2}},
    )
    bridge.apply()
    assertlib.assert_state_match(bridge.state)


@pytest.fixture
def ovs_bridge_with_custom_external_ids():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(
        PORT1,
        ipv4_state={InterfaceIPv4.ENABLED: False},
        ovs_db={OvsDB.EXTERNAL_IDS: {"foo": "abcd", "bak": 2}},
    )
    with bridge.create() as state:
        yield state


def test_ovsdb_remove_external_ids(ovs_bridge_with_custom_external_ids):
    libnmstate.apply(
        {
            Interface.KEY: [
                {
                    Interface.NAME: PORT1,
                    OvsDB.OVS_DB_SUBTREE: {OvsDB.EXTERNAL_IDS: {}},
                }
            ]
        }
    )
    iface_info = statelib.show_only((PORT1,))[Interface.KEY][0]
    assert OvsDB.OVS_DB_SUBTREE not in iface_info


def test_ovsdb_override_external_ids(ovs_bridge_with_custom_external_ids):
    libnmstate.apply(
        {
            Interface.KEY: [
                {
                    Interface.NAME: PORT1,
                    OvsDB.OVS_DB_SUBTREE: {
                        OvsDB.EXTERNAL_IDS: {"new_ids": "haha"}
                    },
                }
            ]
        }
    )
    iface_info = statelib.show_only((PORT1,))[Interface.KEY][0]
    external_ids = iface_info[OvsDB.OVS_DB_SUBTREE][OvsDB.EXTERNAL_IDS]
    assert len(external_ids) == 1
    assert external_ids["new_ids"] == "haha"


def test_ovsdb_preserved_if_not_mentioned(ovs_bridge_with_custom_external_ids):
    libnmstate.apply(
        {Interface.KEY: [{Interface.NAME: PORT1, Interface.MTU: 1501}]}
    )
    iface_info = statelib.show_only((PORT1,))[Interface.KEY][0]
    external_ids = iface_info[OvsDB.OVS_DB_SUBTREE][OvsDB.EXTERNAL_IDS]
    assert len(external_ids) > 1


def test_ovsdb_global_config_add_external_ids_and_remove():
    desired_ovs_config = {
        OvsDB.EXTERNAL_IDS: {TEST_EXTERNAL_IDS_KEY: TEST_EXTERNAL_IDS_VALUE}
    }
    libnmstate.apply({OvsDB.KEY: desired_ovs_config})
    current_ovs_config = libnmstate.show()[OvsDB.KEY]

    assert state_match(desired_ovs_config, current_ovs_config)

    libnmstate.apply(
        {OvsDB.KEY: {OvsDB.EXTERNAL_IDS: {TEST_EXTERNAL_IDS_KEY: None}}}
    )
    current_ovs_config = libnmstate.show()[OvsDB.KEY]

    assert TEST_EXTERNAL_IDS_KEY not in current_ovs_config[OvsDB.EXTERNAL_IDS]


def test_ovsdb_global_config_add_other_config_and_remove():
    desired_ovs_config = {
        OvsDB.OTHER_CONFIG: {TEST_OTHER_CONFIG_KEY: TEST_OTHER_CONFIG_VALUE}
    }
    libnmstate.apply({OvsDB.KEY: desired_ovs_config})
    current_ovs_config = libnmstate.show()[OvsDB.KEY]

    assert state_match(desired_ovs_config, current_ovs_config)

    libnmstate.apply(
        {OvsDB.KEY: {OvsDB.OTHER_CONFIG: {TEST_OTHER_CONFIG_KEY: None}}}
    )
    current_ovs_config = libnmstate.show()[OvsDB.KEY]

    assert TEST_OTHER_CONFIG_KEY not in current_ovs_config[OvsDB.OTHER_CONFIG]


def test_remove_all_ovsdb_global_config():
    libnmstate.apply({OvsDB.KEY: {}})
    current_ovs_config = libnmstate.show()[OvsDB.KEY]

    assert current_ovs_config == {
        OvsDB.EXTERNAL_IDS: {},
        OvsDB.OTHER_CONFIG: {},
    }


def test_ovsdb_global_config_add_delete_mapping(ovs_bridge1):
    desired_ovs_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net1",
                Ovn.BridgeMappings.BRIDGE: "br1",
                Ovn.BridgeMappings.STATE: "present",
            },
        ]
    }
    libnmstate.apply({Ovn.KEY: desired_ovs_config})
    current_ovs_config = libnmstate.show()[Ovn.KEY]

    remove_ovn_state_present(desired_ovs_config)
    assert state_match(desired_ovs_config, current_ovs_config)

    desired_ovs_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net1",
                Ovn.BridgeMappings.BRIDGE: "br1",
                Ovn.BridgeMappings.STATE: "absent",
            },
        ]
    }
    libnmstate.apply({Ovn.KEY: desired_ovs_config})
    assert Ovn.OVN_SUBTREE not in libnmstate.show()


@pytest.fixture
def ovs_bridge1():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})
    with bridge.create():
        yield


@pytest.fixture
def ovs_bridge2():
    bridge = Bridge(BRIDGE2)
    bridge.add_internal_port(PORT2, ipv4_state={InterfaceIPv4.ENABLED: False})
    with bridge.create():
        yield


@pytest.fixture
def ovn_bridge_mapping_net1(ovs_bridge1):
    ovn_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net1",
                Ovn.BridgeMappings.BRIDGE: BRIDGE1,
            },
        ]
    }
    libnmstate.apply({Ovn.KEY: ovn_config})
    yield ovn_config
    libnmstate.apply(
        {
            Ovn.KEY: {
                Ovn.BRIDGE_MAPPINGS: [
                    {
                        Ovn.BridgeMappings.LOCALNET: "net1",
                        Ovn.BridgeMappings.STATE: "absent",
                    },
                ]
            }
        }
    )


@pytest.fixture
def ovn_bridge_mapping_net2(ovs_bridge2):
    ovn_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net2",
                Ovn.BridgeMappings.BRIDGE: BRIDGE2,
                Ovn.BridgeMappings.STATE: "present",
            },
        ]
    }
    libnmstate.apply({Ovn.KEY: ovn_config})
    yield ovn_config
    libnmstate.apply(
        {
            Ovn.KEY: {
                Ovn.BRIDGE_MAPPINGS: [
                    {
                        Ovn.BridgeMappings.LOCALNET: "net2",
                        Ovn.BridgeMappings.STATE: "absent",
                    },
                ]
            }
        }
    )


def test_ovn_global_config_add_delete_single_mapping(
    ovs_bridge2, ovn_bridge_mapping_net1
):
    desired_ovs_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net123",
                Ovn.BridgeMappings.BRIDGE: BRIDGE2,
                Ovn.BridgeMappings.STATE: "present",
            },
        ]
    }
    libnmstate.apply({Ovn.KEY: desired_ovs_config})
    current_ovs_config = libnmstate.show()[Ovn.KEY]

    desired_ovs_config[Ovn.BRIDGE_MAPPINGS] += ovn_bridge_mapping_net1[
        Ovn.BRIDGE_MAPPINGS
    ]
    desired_ovs_config[Ovn.BRIDGE_MAPPINGS] = sorted(
        desired_ovs_config[Ovn.BRIDGE_MAPPINGS],
        key=lambda mapping: mapping[Ovn.BridgeMappings.LOCALNET],
    )
    remove_ovn_state_present(desired_ovs_config)
    assert state_match(
        desired_ovs_config,
        current_ovs_config,
    )

    desired_ovs_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net123",
                Ovn.BridgeMappings.STATE: "absent",
            },
        ]
    }
    libnmstate.apply({Ovn.KEY: desired_ovs_config})
    assert libnmstate.show()[Ovn.KEY] == ovn_bridge_mapping_net1


def test_ovn_global_config_modify_and_delete_mappings(
    ovn_bridge_mapping_net1, ovn_bridge_mapping_net2
):
    desired_ovs_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net1",
                Ovn.BridgeMappings.BRIDGE: BRIDGE2,
            },
            {
                Ovn.BridgeMappings.LOCALNET: "net2",
                Ovn.BridgeMappings.STATE: "absent",
            },
        ]
    }
    libnmstate.apply({Ovn.KEY: desired_ovs_config})
    current_ovs_config = libnmstate.show()[Ovn.KEY]
    desired_ovs_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net1",
                Ovn.BridgeMappings.BRIDGE: BRIDGE2,
            },
        ]
    }
    assert state_match(desired_ovs_config, current_ovs_config)


def test_ovsdb_global_config_cannot_use_ovn_bridge_mappings_external_id():
    desired_ovs_config = {
        OvsDB.EXTERNAL_IDS: {
            TEST_EXTERNAL_IDS_MAPPING_KEY: TEST_EXTERNAL_IDS_MAPPING_VALUE,
        }
    }
    with pytest.raises(NmstateValueError):
        libnmstate.apply({OvsDB.KEY: desired_ovs_config})


def test_ovsdb_global_config_clearing_ext_ids_preserves_existing_mappings(
    ovn_bridge_mapping_net1,
):
    desired_ovs_config = {
        OvsDB.EXTERNAL_IDS: {},
    }
    libnmstate.apply({OvsDB.KEY: desired_ovs_config})
    current_ovs_config = libnmstate.show()[Ovn.KEY]

    assert current_ovs_config == ovn_bridge_mapping_net1


def test_ovn_bridge_mappings_cannot_have_duplicate_localnet_keys(ovs_bridge2):
    desired_ovs_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net1",
                Ovn.BridgeMappings.BRIDGE: BRIDGE2,
            },
            {
                Ovn.BridgeMappings.LOCALNET: "net1",
                Ovn.BridgeMappings.STATE: "absent",
            },
        ]
    }
    with pytest.raises(NmstateValueError):
        libnmstate.apply({Ovn.KEY: desired_ovs_config})


@pytest.fixture
def ovsdb_global_config_external_ids():
    ovs_config = {
        OvsDB.EXTERNAL_IDS: {TEST_EXTERNAL_IDS_KEY: TEST_EXTERNAL_IDS_VALUE}
    }
    libnmstate.apply({OvsDB.KEY: ovs_config})
    yield ovs_config
    libnmstate.apply(
        {OvsDB.KEY: {OvsDB.EXTERNAL_IDS: {TEST_EXTERNAL_IDS_KEY: None}}}
    )


def test_mappings_update_does_not_clear_other_ext_ids(
    ovsdb_global_config_external_ids,
    ovn_bridge_mapping_net1,
):
    current_ovs_config = libnmstate.show()[OvsDB.KEY]
    assert current_ovs_config.pop(OvsDB.OTHER_CONFIG) == {}
    assert (
        ovsdb_global_config_external_ids[OvsDB.EXTERNAL_IDS].items()
        <= current_ovs_config[OvsDB.EXTERNAL_IDS].items()
    )

    current_ovn_config = libnmstate.show()[Ovn.KEY]
    assert current_ovn_config == ovn_bridge_mapping_net1


def test_ovsdb_global_config_untouched_if_not_defined(
    ovsdb_global_config_external_ids,
):
    desired_ovs_config = ovsdb_global_config_external_ids
    libnmstate.apply({})

    current_ovs_config = libnmstate.show()[OvsDB.KEY]
    assert state_match(desired_ovs_config, current_ovs_config)


@pytest.fixture
def ovs_bridge_with_patch_ports():
    patch0_state = {OVSInterface.Patch.PEER: "patch1"}
    patch1_state = {OVSInterface.Patch.PEER: "patch0"}
    bridge = Bridge(BRIDGE0)
    bridge.add_internal_port(PATCH0, patch_state=patch0_state)
    desired_state = bridge.state
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PATCH1, patch_state=patch1_state)
    desired_state[Interface.KEY].extend(bridge.state[Interface.KEY])
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)
    yield
    for iface in desired_state[Interface.KEY]:
        iface[Interface.STATE] = InterfaceState.ABSENT
    libnmstate.apply(desired_state)
    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(BRIDGE0)
    assertlib.assert_absent(PATCH0)
    assertlib.assert_absent(PATCH1)


class TestOvsPatch:
    def test_create_and_remove_patch_port(self, ovs_bridge_with_patch_ports):
        pass

    def test_patch_interface_does_not_have_mtu(self):
        patch0_state = {OVSInterface.Patch.PEER: "patch1"}
        patch1_state = {OVSInterface.Patch.PEER: "patch0"}
        bridge = Bridge(BRIDGE0)
        bridge.add_internal_port(PATCH0, patch_state=patch0_state)
        desired_state = bridge.state
        bridge = Bridge(BRIDGE1)
        bridge.add_internal_port(PATCH1, patch_state=patch1_state)
        desired_state[Interface.KEY].extend(bridge.state[Interface.KEY])
        try:
            libnmstate.apply(desired_state)
            patch0_state = statelib.show_only((PATCH0,))
            assert not patch0_state[Interface.KEY][0].get(Interface.MTU)
        finally:
            for iface in desired_state[Interface.KEY]:
                iface[Interface.STATE] = InterfaceState.ABSENT
            libnmstate.apply(desired_state)

    def test_add_patch_to_existing_interface_invalid(self):
        patch0_state = {OVSInterface.Patch.PEER: "falsepatch"}
        bridge = Bridge(BRIDGE0)
        bridge.add_internal_port(PATCH0)
        desired_state = bridge.state
        bridge = Bridge(BRIDGE1)
        bridge.add_internal_port(PATCH1)
        desired_state[Interface.KEY].extend(bridge.state[Interface.KEY])
        try:
            desired_state[Interface.KEY][1][
                OVSInterface.PATCH_CONFIG_SUBTREE
            ] = patch0_state
            desired_state[Interface.KEY][1][Interface.MTU] = 1500

            with pytest.raises(NmstateValueError):
                libnmstate.apply(desired_state)
        finally:
            for iface in desired_state[Interface.KEY]:
                iface[Interface.STATE] = InterfaceState.ABSENT
                iface[OVSInterface.PATCH_CONFIG_SUBTREE] = {}
            libnmstate.apply(desired_state)

        assertlib.assert_absent(BRIDGE1)
        assertlib.assert_absent(BRIDGE0)
        assertlib.assert_absent(PATCH0)
        assertlib.assert_absent(PATCH1)

    def test_add_patch_to_existing_interface_valid(self):
        patch0_state = {OVSInterface.Patch.PEER: "patch1"}
        patch1_state = {OVSInterface.Patch.PEER: "patch0"}
        bridge = Bridge(BRIDGE0)
        bridge.add_internal_port(PATCH0)
        desired_state = bridge.state
        bridge = Bridge(BRIDGE1)
        bridge.add_internal_port(PATCH1)
        desired_state[Interface.KEY].extend(bridge.state[Interface.KEY])
        try:
            desired_state[Interface.KEY][1].pop(Interface.MTU, None)
            desired_state[Interface.KEY][1].pop(Interface.MAC, None)
            desired_state[Interface.KEY][1][
                OVSInterface.PATCH_CONFIG_SUBTREE
            ] = patch0_state
            desired_state[Interface.KEY][3].pop(Interface.MTU, None)
            desired_state[Interface.KEY][3].pop(Interface.MAC, None)
            desired_state[Interface.KEY][3][
                OVSInterface.PATCH_CONFIG_SUBTREE
            ] = patch1_state

            libnmstate.apply(desired_state)
            assertlib.assert_state_match(desired_state)
        finally:
            for iface in desired_state[Interface.KEY]:
                iface[Interface.STATE] = InterfaceState.ABSENT
            libnmstate.apply(desired_state)

        assertlib.assert_absent(BRIDGE1)
        assertlib.assert_absent(BRIDGE0)
        assertlib.assert_absent(PATCH0)
        assertlib.assert_absent(PATCH1)

    def test_change_ovsdb_ext_id_of_ovs_path(
        self, ovs_bridge_with_patch_ports
    ):
        libnmstate.apply(
            {
                Interface.KEY: [
                    {
                        Interface.NAME: PATCH0,
                        OvsDB.KEY: {
                            OvsDB.EXTERNAL_IDS: {
                                "foo": "abc",
                            }
                        },
                    },
                    {
                        Interface.NAME: PATCH1,
                        OvsDB.KEY: {
                            OvsDB.EXTERNAL_IDS: {
                                "foo": "abd",
                            }
                        },
                    },
                ]
            }
        )


@pytest.mark.tier1
def test_create_internal_port_with_explict_mtu():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(
        PORT1,
        mac=MAC1,
        mtu=1501,
        ipv4_state={
            InterfaceIPv4.ENABLED: True,
            InterfaceIPv4.ADDRESS: [
                {
                    InterfaceIPv4.ADDRESS_IP: "192.0.2.1",
                    InterfaceIPv4.ADDRESS_PREFIX_LENGTH: 24,
                }
            ],
        },
    )

    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(PORT1)


@pytest.mark.tier1
def test_change_mtu_of_existing_internal_port(bridge_with_ports):
    state = statelib.show_only((PORT1,))
    state[Interface.KEY][0][Interface.MTU] = 1501

    libnmstate.apply(state)

    assertlib.assert_state_match(state)


@pytest.mark.tier1
def test_create_ovs_with_internal_ports_in_reverse_order():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT2)
    bridge.add_internal_port(PORT1)

    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(PORT1)
    assertlib.assert_absent(PORT2)


def test_create_memory_only_ovs_bridge():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT1)

    try:
        libnmstate.apply(bridge.state, save_to_disk=False)
    finally:
        libnmstate.apply(
            {
                Interface.KEY: [
                    {
                        Interface.NAME: BRIDGE1,
                        Interface.STATE: InterfaceState.ABSENT,
                    }
                ]
            }
        )


def test_remove_all_ovs_ports(bridge_with_ports):
    libnmstate.apply(
        {
            Interface.KEY: [
                {
                    Interface.NAME: BRIDGE1,
                    OVSBridge.CONFIG_SUBTREE: {OVSBridge.PORT_SUBTREE: []},
                }
            ]
        }
    )
    assertlib.assert_absent(PORT1)


def _netdev_ovs_bridge_state(name):
    return {
        Interface.KEY: [
            {
                Interface.NAME: name,
                Interface.TYPE: InterfaceType.OVS_BRIDGE,
                Interface.STATE: InterfaceState.UP,
                OVSBridge.CONFIG_SUBTREE: {
                    OVSBridge.ALLOW_EXTRA_PORTS: True,
                    OVSBridge.OPTIONS_SUBTREE: {
                        OVSBridge.Options.DATAPATH: "netdev",
                    },
                    OVSBridge.PORT_SUBTREE: [{OVSBridge.Port.NAME: name}],
                },
            },
            {
                Interface.NAME: name,
                Interface.TYPE: InterfaceType.OVS_INTERFACE,
                Interface.STATE: InterfaceState.UP,
                Interface.IPV4: {InterfaceIPv4.ENABLED: False},
                Interface.IPV6: {InterfaceIPv6.ENABLED: False},
            },
        ]
    }


def _absent_ovs_bridge(name):
    return {
        Interface.KEY: [
            {
                Interface.NAME: name,
                Interface.TYPE: InterfaceType.OVS_BRIDGE,
                Interface.STATE: InterfaceState.ABSENT,
            }
        ]
    }


def _ovsdb_external_ids(table, name):
    rc, output, _ = cmdlib.exec_cmd(
        ["ovs-vsctl", "get", table, name, "external_ids"]
    )
    if rc != 0:
        return None
    return output


def _bridge_exists(name):
    return cmdlib.exec_cmd(["ovs-vsctl", "br-exists", name])[0] == 0


def _delete_leftover_nm_profiles(name):
    rc, output, _ = cmdlib.exec_cmd(
        "nmcli -t -f UUID,NAME connection show".split()
    )
    if rc != 0:
        return
    for line in output.splitlines():
        uuid, sep, profile = line.partition(":")
        if sep and profile == name:
            cmdlib.exec_cmd(["nmcli", "connection", "delete", uuid])


def _cleanup_ovs_bridge(name):
    cmdlib.exec_cmd(["ovs-vsctl", "--if-exists", "del-br", name])
    _delete_leftover_nm_profiles(name)


def _assert_nm_failure_not_reported_up(name):
    rc, output, _ = cmdlib.exec_cmd(
        "nmcli -t -f DEVICE,TYPE,STATE device status".split(), check=True
    )
    failed_types = []
    for line in output.splitlines():
        device, sep, rest = line.partition(":")
        if not sep or device != name:
            continue
        dev_type, sep, state = rest.partition(":")
        if dev_type.startswith("ovs-") and state in (
            "failed",
            "deactivating",
        ):
            failed_types.append(dev_type)
    if not failed_types:
        return
    showed = statelib.show_only((name,))
    for iface in showed.get(Interface.KEY, []):
        if iface.get(Interface.STATE) == InterfaceState.UP and iface.get(
            Interface.TYPE
        ) in (InterfaceType.OVS_BRIDGE, InterfaceType.OVS_INTERFACE):
            pytest.fail(
                f"{name} {iface[Interface.TYPE]} is up in nmstate while "
                f"NetworkManager reports {failed_types} as failed or "
                f"deactivating: {output}"
            )


def test_nmstate_created_ovs_netdev_bridge_has_ownership_and_removes():
    name = "ownbr0"
    _cleanup_ovs_bridge(name)
    try:
        libnmstate.apply(_netdev_ovs_bridge_state(name))
        for table in ("Bridge", "Port", "Interface"):
            external_ids = _ovsdb_external_ids(table, name)
            assert external_ids is not None
            assert "NM.connection.uuid" in external_ids

        libnmstate.apply(_absent_ovs_bridge(name))
        assert not _bridge_exists(name)
        assert _ovsdb_external_ids("Interface", name) is None
        assert _ovsdb_external_ids("Port", name) is None
    finally:
        _cleanup_ovs_bridge(name)


def test_external_ovs_bridge_apply_requires_nm_activation():
    name = "extbr0"
    _cleanup_ovs_bridge(name)
    cmdlib.exec_cmd(
        [
            "ovs-vsctl",
            "add-br",
            name,
            "--",
            "set",
            "Bridge",
            name,
            "datapath_type=netdev",
        ],
        check=True,
    )
    adopted = False
    try:
        try:
            libnmstate.apply(_netdev_ovs_bridge_state(name))
            adopted = True
        except NmstateVerificationError as exc:
            assert "NetworkManager" in str(exc)
            adopted = False

        if adopted:
            for table in ("Bridge", "Port", "Interface"):
                external_ids = _ovsdb_external_ids(table, name)
                assert external_ids is not None
                assert "NM.connection.uuid" in external_ids
            libnmstate.apply(_absent_ovs_bridge(name))
            assert not _bridge_exists(name)
            assert _ovsdb_external_ids("Interface", name) is None
        else:
            assert _bridge_exists(name)
            for table in ("Bridge", "Port", "Interface"):
                external_ids = _ovsdb_external_ids(table, name)
                if external_ids is None:
                    continue
                assert "NM.connection.uuid" not in external_ids
            _assert_nm_failure_not_reported_up(name)
    finally:
        _cleanup_ovs_bridge(name)


def test_modify_state_do_not_remove_unmanaged_ovs(eth1_up):
    with unmanaged_ovs_bridge():
        eth1_up[Interface.KEY][0][Interface.MTU] = 1400
        libnmstate.apply(eth1_up)
        current_state = statelib.show_only((BRIDGE0,))
        assert len(current_state[Interface.KEY])
        assert current_state[Interface.KEY][0][Interface.NAME] == BRIDGE0


@contextmanager
def unmanaged_ovs_bridge():
    rc, _, _ = cmdlib.exec_cmd(
        "ovs-vsctl add-br br0 -- set Bridge br0 fail-mode=secure".split(),
        check=True,
    )
    assert rc == RC_SUCCESS
    try:
        yield
    finally:
        rc, _, _ = cmdlib.exec_cmd("ovs-vsctl del-br br0".split(), check=True)
        assert rc == RC_SUCCESS


def test_expect_failure_when_create_ovs_interface_without_bridge():
    with pytest.raises(NmstateValueError):
        libnmstate.apply(
            {
                Interface.KEY: [
                    {
                        Interface.NAME: "ovs0",
                        Interface.TYPE: InterfaceType.OVS_INTERFACE,
                        Interface.STATE: InterfaceState.UP,
                    }
                ]
            }
        )


@pytest.mark.tier1
def test_create_vlan_over_ovs_iface_with_use_same_name_as_bridge(
    ovs_bridge1_with_internal_port_same_name,
):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: "vlan101",
                Interface.TYPE: InterfaceType.VLAN,
                VLAN.CONFIG_SUBTREE: {VLAN.ID: 101, VLAN.BASE_IFACE: BRIDGE1},
            }
        ]
    }
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


def test_create_vxlan_over_ovs_iface_with_use_same_name_as_bridge(
    ovs_bridge1_with_internal_port_same_name,
):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: "vlan101",
                Interface.TYPE: InterfaceType.VXLAN,
                VXLAN.CONFIG_SUBTREE: {
                    VXLAN.ID: 101,
                    VXLAN.BASE_IFACE: BRIDGE1,
                    VXLAN.REMOTE: "192.0.2.251",
                },
            }
        ]
    }
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


def test_create_mac_vlan_over_ovs_iface_with_use_same_name_as_bridge(
    ovs_bridge1_with_internal_port_same_name,
):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: "mac_vlan101",
                Interface.TYPE: InterfaceType.MAC_VLAN,
                MacVlan.CONFIG_SUBTREE: {
                    MacVlan.BASE_IFACE: BRIDGE1,
                    MacVlan.MODE: MacVlan.Mode.PASSTHRU,
                    MacVlan.PROMISCUOUS: False,
                },
            }
        ]
    }
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


def test_create_mac_tap_over_ovs_iface_with_use_same_name_as_bridge(
    ovs_bridge1_with_internal_port_same_name,
):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: "mac_tap0",
                Interface.TYPE: InterfaceType.MAC_VTAP,
                MacVtap.CONFIG_SUBTREE: {
                    MacVtap.BASE_IFACE: BRIDGE1,
                    MacVtap.MODE: MacVtap.Mode.PASSTHRU,
                    MacVtap.PROMISCUOUS: False,
                },
            }
        ]
    }
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


def test_ignore_ovs_system_kernel_nic(bridge_with_ports):
    assert not statelib.show_only(("ovs-system",))[Interface.KEY]


@pytest.mark.tier1
def test_set_static_to_ovs_interface_with_the_same_name_bridge(
    ovs_bridge1_with_internal_port_same_name,
):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: BRIDGE1,
                Interface.TYPE: InterfaceType.OVS_INTERFACE,
                Interface.IPV4: {
                    InterfaceIPv4.ENABLED: True,
                    InterfaceIPv4.ADDRESS: [
                        {
                            InterfaceIPv4.ADDRESS_IP: "192.0.2.1",
                            InterfaceIPv4.ADDRESS_PREFIX_LENGTH: 24,
                        }
                    ],
                },
            }
        ]
    }
    libnmstate.apply(desired_state)

    def _ovs_iface_got_ip():
        state = statelib.show_only((BRIDGE1,))
        if len(state[Interface.KEY]) != 2:
            return False
        cur_iface_state = None
        for iface in state[Interface.KEY]:
            if iface[Interface.TYPE] == InterfaceType.OVS_INTERFACE:
                cur_iface_state = iface
                break
        return cur_iface_state and cur_iface_state[Interface.IPV4][
            InterfaceIPv4.ADDRESS
        ] == [
            {
                InterfaceIPv4.ADDRESS_IP: "192.0.2.1",
                InterfaceIPv4.ADDRESS_PREFIX_LENGTH: 24,
            }
        ]

    assert retry_till_true_or_timeout(RETRY_TIMEOUT, _ovs_iface_got_ip)


@pytest.fixture
def ovs_bridge_with_dhcp_route_table_500(bridge_with_ports):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: PORT1,
                Interface.TYPE: InterfaceType.OVS_INTERFACE,
                Interface.IPV4: {
                    InterfaceIPv4.ENABLED: True,
                    InterfaceIPv4.DHCP: True,
                    InterfaceIPv4.AUTO_ROUTE_TABLE_ID: 500,
                },
            }
        ]
    }
    libnmstate.apply(desired_state)
    yield


@pytest.mark.tier1
def test_add_route_rule_to_ovs_interface_dhcp_auto_route_table(
    ovs_bridge_with_dhcp_route_table_500,
):
    route_rule = {
        RouteRule.IP_FROM: "192.0.2.0/24",
        RouteRule.ROUTE_TABLE: 500,
    }
    desired_state = {RouteRule.KEY: {RouteRule.CONFIG: [route_rule]}}
    libnmstate.apply(desired_state)

    iprule.ip_rule_exist_in_os(route_rule)


@pytest.fixture
def cleanup_ovs_bridge_and_bond():
    yield
    libnmstate.apply(
        {
            Interface.KEY: [
                {
                    Interface.NAME: BRIDGE0,
                    Interface.STATE: InterfaceState.ABSENT,
                },
                {
                    Interface.NAME: BOND1,
                    Interface.STATE: InterfaceState.ABSENT,
                },
            ]
        }
    )


@pytest.mark.tier1
def test_attach_linux_bond_to_ovs_bridge(
    cleanup_ovs_bridge_and_bond, eth1_up, eth2_up
):
    desired_state = yaml.load(
        """---
        interfaces:
          - name: bond1
            state: up
            type: bond
            link-aggregation:
              mode: active-backup
              options:
                miimon: 140
                primary: eth1
              port:
                - eth1
                - eth2
          - name: br0
            type: ovs-bridge
            state: up
            bridge:
              options:
                stp:
                  enabled: false
              port:
                - name: bond1
            """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


@pytest.mark.tier1
@pytest.mark.parametrize("clear_db", [{}, {"other_config": {}}])
def test_linux_bond_ovs_port_db_roundtrip(
    cleanup_ovs_bridge_and_bond, eth1_up, clear_db
):
    desired_state = load_yaml(
        """---
        interfaces:
        - name: bond1
          type: bond
          state: up
          ipv4:
            enabled: false
          ipv6:
            enabled: false
          link-aggregation:
            mode: active-backup
            options:
              primary: eth1
            port:
            - eth1
          ovs-db:
            other_config:
              emc-insert-inv-prob: "90"
        - name: br0
          type: ovs-bridge
          state: up
          bridge:
            options:
              stp:
                enabled: true
            port:
            - name: bond1
              ovs-db:
                external_ids:
                  owner: nmstate
                other_config:
                  stp-path-cost: "2"
        """
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)
    _assert_linux_bond_ovs_port_path_cost("2")

    # The Port and Interface tables must retain their separate settings.
    assert (
        cmdlib.exec_cmd(
            [
                "ovs-vsctl",
                "get",
                "Interface",
                BOND1,
                "other_config:emc-insert-inv-prob",
            ],
            check=True,
        )[1].strip()
        == '"90"'
    )
    shown = statelib.show_only((BRIDGE0, BOND1))
    shown_bond = next(
        iface
        for iface in shown[Interface.KEY]
        if iface[Interface.NAME] == BOND1
        and iface[Interface.TYPE] == InterfaceType.BOND
    )
    assert (
        shown_bond[OvsDB.OVS_DB_SUBTREE][OvsDB.OTHER_CONFIG][
            "emc-insert-inv-prob"
        ]
        == "90"
    )
    shown_bridge = next(
        iface
        for iface in shown[Interface.KEY]
        if iface[Interface.NAME] == BRIDGE0
        and iface[Interface.TYPE] == InterfaceType.OVS_BRIDGE
    )
    shown_port = next(
        port
        for port in shown_bridge[OVSBridge.CONFIG_SUBTREE][
            OVSBridge.PORT_SUBTREE
        ]
        if port[Interface.NAME] == BOND1
    )
    port_db = shown_port[OVSBridge.Port.OVS_DB_SUBTREE]
    assert port_db[OvsDB.EXTERNAL_IDS]["owner"] == "nmstate"
    assert port_db[OvsDB.OTHER_CONFIG]["stp-path-cost"] == "2"
    libnmstate.apply(shown)
    assertlib.assert_state_match(shown)
    _assert_linux_bond_ovs_port_path_cost("2")

    # An unrelated port update must preserve the OVSDB settings.
    bridge = desired_state[Interface.KEY][1]
    port = bridge[OVSBridge.CONFIG_SUBTREE][OVSBridge.PORT_SUBTREE][0]
    port.pop(OVSBridge.Port.OVS_DB_SUBTREE)
    libnmstate.apply({Interface.KEY: [bridge]})
    _assert_linux_bond_ovs_port_path_cost("2")

    port[OVSBridge.Port.OVS_DB_SUBTREE] = {
        OvsDB.OTHER_CONFIG: {"stp-path-cost": "4"}
    }
    libnmstate.apply({Interface.KEY: [bridge]})
    _assert_linux_bond_ovs_port_path_cost("4")

    port[OVSBridge.Port.OVS_DB_SUBTREE] = clear_db
    libnmstate.apply({Interface.KEY: [bridge]})
    assert (
        cmdlib.exec_cmd(
            ["ovs-vsctl", "get", "Port", BOND1, "other_config"], check=True
        )[1].strip()
        == "{}"
    )
    shown_bridge = statelib.show_only((BRIDGE0,))[Interface.KEY][0]
    shown_port = shown_bridge[OVSBridge.CONFIG_SUBTREE][
        OVSBridge.PORT_SUBTREE
    ][0]
    assert not shown_port.get(OVSBridge.Port.OVS_DB_SUBTREE, {}).get(
        OvsDB.OTHER_CONFIG
    )


def _assert_linux_bond_ovs_port_path_cost(value):
    assert (
        cmdlib.exec_cmd(
            [
                "ovs-vsctl",
                "get",
                "Port",
                BOND1,
                "other_config:stp-path-cost",
            ],
            check=True,
        )[1].strip()
        == f'"{value}"'
    )


@pytest.fixture
def cleanup_ovs_bridge_bond_vlan():
    yield
    libnmstate.apply(
        {
            Interface.KEY: [
                {
                    Interface.NAME: BRIDGE0,
                    Interface.STATE: InterfaceState.ABSENT,
                },
                {
                    Interface.NAME: BOND1,
                    Interface.STATE: InterfaceState.ABSENT,
                },
                {
                    Interface.NAME: VLAN_IFNAME,
                    Interface.STATE: InterfaceState.ABSENT,
                },
            ]
        }
    )


# OpenShift Bare-Metal Networking commonly deploys this layered topology:
# OVS bridge -> Linux bond -> VLAN -> physical Ethernet.
# https://redhat.atlassian.net/browse/NMT-1147
@pytest.mark.tier1
def test_attach_linux_bond_over_vlan_to_ovs_bridge(
    cleanup_ovs_bridge_bond_vlan, eth1_up
):
    desired_state = yaml.load(
        f"""---
        interfaces:
          - name: {VLAN_IFNAME}
            state: up
            type: vlan
            vlan:
              id: 101
              base-iface: eth1
          - name: {BOND1}
            state: up
            type: bond
            link-aggregation:
              mode: active-backup
              port:
                - {VLAN_IFNAME}
          - name: {BRIDGE0}
            type: ovs-bridge
            state: up
            bridge:
              options:
                stp:
                  enabled: false
              port:
                - name: {BOND1}
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


@pytest.mark.skipif(
    not os.environ.get("TEST_PCI_PATH"),
    reason="Need to define TEST_PCI_PATH for OVS DPDK tests.",
)
class TestOvsDpdk:
    def test_create_ovs_dpdk_and_remove(self):
        dpdk0_state = {OVSInterface.Dpdk.DEVARGS: _test_pci_path()}
        bridge = Bridge(BRIDGE0)
        bridge.add_internal_port(PORT1, dpdk_state=dpdk0_state)
        bridge.set_options({OVSBridge.Options.DATAPATH: "netdev"})
        desired_state = bridge.state
        try:
            libnmstate.apply(desired_state)
            assertlib.assert_state_match(desired_state)
        finally:
            for iface in desired_state[Interface.KEY]:
                iface[Interface.STATE] = InterfaceState.ABSENT
            libnmstate.apply(desired_state)

        assertlib.assert_absent(BRIDGE0)
        assertlib.assert_absent(PORT1)

    @pytest.mark.tier1
    def test_create_ovs_dpdk_with_rx_queue(self):
        dpdk0_state = {
            OVSInterface.Dpdk.DEVARGS: _test_pci_path(),
            OVSInterface.Dpdk.RX_QUEUE: 10,
        }
        bridge = Bridge(BRIDGE0)
        bridge.add_internal_port(PORT1, dpdk_state=dpdk0_state)
        bridge.set_options({OVSBridge.Options.DATAPATH: "netdev"})
        desired_state = bridge.state
        try:
            libnmstate.apply(desired_state)
            assertlib.assert_state_match(desired_state)
        finally:
            for iface in desired_state[Interface.KEY]:
                iface[Interface.STATE] = InterfaceState.ABSENT
            libnmstate.apply(desired_state)

        assertlib.assert_absent(BRIDGE0)
        assertlib.assert_absent(PORT1)

    @pytest.mark.parametrize("datapaths", ("netdev", "system"))
    def test_create_ovs_dpdk_with_datapath(self, datapaths):
        dpdk0_state = {OVSInterface.Dpdk.DEVARGS: _test_pci_path()}
        bridge = Bridge(BRIDGE0)
        bridge.add_internal_port(PORT1, dpdk_state=dpdk0_state)
        bridge.set_options({OVSBridge.Options.DATAPATH: datapaths})
        desired_state = bridge.state
        try:
            libnmstate.apply(desired_state)
            assertlib.assert_state_match(desired_state)
        finally:
            for iface in desired_state[Interface.KEY]:
                iface[Interface.STATE] = InterfaceState.ABSENT
            libnmstate.apply(desired_state)

        assertlib.assert_absent(BRIDGE0)
        assertlib.assert_absent(PORT1)

    def test_create_ovs_dpdk_queue_descriptor(self):
        dpdk0_state = {
            OVSInterface.Dpdk.DEVARGS: _test_pci_path(),
            OVSInterface.Dpdk.N_RXQ_DESC: 1024,
            OVSInterface.Dpdk.N_TXQ_DESC: 2048,
            OVSInterface.Dpdk.LSC_INTERRUPT: True,
        }
        bridge = Bridge(BRIDGE0)
        bridge.add_internal_port(PORT1, dpdk_state=dpdk0_state)
        bridge.set_options({OVSBridge.Options.DATAPATH: "netdev"})
        desired_state = bridge.state
        try:
            libnmstate.apply(desired_state)
            assertlib.assert_state_match(desired_state)
        finally:
            for iface in desired_state[Interface.KEY]:
                iface[Interface.STATE] = InterfaceState.ABSENT
            libnmstate.apply(desired_state)

        assertlib.assert_absent(BRIDGE0)
        assertlib.assert_absent(PORT1)


@pytest.fixture
def unmanged_ovs_vxlan():
    cmdlib.exec_cmd("ovs-vsctl add-br br0_with_vxlan".split(), check=True)
    cmdlib.exec_cmd(
        "ovs-vsctl add-port br0_with_vxlan vx_node1 -- "
        "set interface vx_node1 type=vxlan options:remote_ip=192.168.122.174 "
        "options:dst_port=8472".split(),
        check=True,
    )
    cmdlib.exec_cmd(
        "nmcli d set vxlan_sys_8472 managed false".split(), check=True
    )
    try:
        yield
    finally:
        cmdlib.exec_cmd("ovs-vsctl del-br br0_with_vxlan".split())


@pytest.mark.tier1
def test_ovs_vxlan_in_current_not_impact_others(unmanged_ovs_vxlan):
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})
    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)


def test_add_new_ovs_interface_to_existing(bridge_with_ports):
    bridge = bridge_with_ports
    bridge.add_internal_port(
        PORT2,
        ipv4_state={InterfaceIPv4.ENABLED: False},
    )
    bridge.apply()
    assertlib.assert_state_match(bridge.state)


@pytest.fixture
def clean_new_veth():
    yield
    libnmstate.apply(
        {
            Interface.KEY: [
                {Interface.NAME: VETH1, Interface.STATE: InterfaceState.ABSENT}
            ]
        }
    )


def test_add_new_sys_veth_interface_to_existing_ovs_bridge(
    bridge_with_ports, clean_new_veth
):
    bridge = bridge_with_ports
    bridge.add_system_port(VETH1)
    desired_state = bridge.state
    desired_state[Interface.KEY].append(
        {
            Interface.NAME: VETH1,
            Interface.TYPE: InterfaceType.VETH,
            Veth.CONFIG_SUBTREE: {
                Veth.PEER: VETH1_PEER,
            },
        }
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


@pytest.fixture
def ovsdb_global_db():
    original = libnmstate.show()[OvsDB.KEY]
    libnmstate.apply(
        {
            OvsDB.KEY: {
                OvsDB.EXTERNAL_IDS: {
                    "opt1": "value1",
                    "opt2": "value2",
                },
                OvsDB.OTHER_CONFIG: {
                    "flow-restore-wait": "true",
                },
            }
        }
    )
    yield
    libnmstate.apply({OvsDB.KEY: {}})
    libnmstate.apply({OvsDB.KEY: original})


def test_ovsdb_global_merged_desired_with_current(ovsdb_global_db):
    desired_state = {
        OvsDB.KEY: {
            OvsDB.EXTERNAL_IDS: {
                "opt1": None,
                "opt2": "value2new",
            },
            OvsDB.OTHER_CONFIG: {
                "flow-restore-wait": None,
                "tc-policy": "skip_hw",
            },
        }
    }
    libnmstate.apply(desired_state)

    current = libnmstate.show()[OvsDB.KEY]

    assert "opt1" not in current[OvsDB.EXTERNAL_IDS]
    assert current[OvsDB.EXTERNAL_IDS]["opt2"] == "value2new"
    assert "flow-restore-wait" not in current[OvsDB.OTHER_CONFIG]
    assert current[OvsDB.OTHER_CONFIG]["tc-policy"] == "skip_hw"


def test_ovsdb_global_preserve_not_mentioned(ovsdb_global_db):
    desired_state = {
        OvsDB.KEY: {
            OvsDB.OTHER_CONFIG: {
                "flow-restore-wait": None,
                "tc-policy": "skip_hw",
            },
        }
    }
    libnmstate.apply(desired_state)

    current = libnmstate.show()[OvsDB.KEY]

    assert current[OvsDB.EXTERNAL_IDS]["opt1"] == "value1"
    assert current[OvsDB.EXTERNAL_IDS]["opt2"] == "value2"
    assert "flow-restore-wait" not in current[OvsDB.OTHER_CONFIG]
    assert current[OvsDB.OTHER_CONFIG]["tc-policy"] == "skip_hw"


def test_ovsdb_global_remove_all(ovsdb_global_db):
    desired_state = {OvsDB.KEY: {}}
    libnmstate.apply(desired_state)

    current = libnmstate.show()[OvsDB.KEY]

    assert not current[OvsDB.EXTERNAL_IDS]


def test_ovsdb_global_remove_all_external_ids(ovsdb_global_db):
    desired_state = {OvsDB.KEY: {OvsDB.EXTERNAL_IDS: {}}}
    libnmstate.apply(desired_state)

    current = libnmstate.show()[OvsDB.KEY]

    assert not current[OvsDB.EXTERNAL_IDS]
    assert current[OvsDB.OTHER_CONFIG]["flow-restore-wait"] == "true"


def test_ovsdb_global_remove_all_other_config(ovsdb_global_db):
    desired_state = {OvsDB.KEY: {OvsDB.OTHER_CONFIG: {}}}
    libnmstate.apply(desired_state)

    current = libnmstate.show()[OvsDB.KEY]

    assert not current[OvsDB.OTHER_CONFIG]
    assert current[OvsDB.EXTERNAL_IDS]["opt1"] == "value1"
    assert current[OvsDB.EXTERNAL_IDS]["opt2"] == "value2"


def test_change_ovs_intenral_iface_ext_id_with_br_port_not_mentioned(
    bridge_with_ports,
):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: BRIDGE1,
                Interface.TYPE: InterfaceType.OVS_BRIDGE,
            },
            {
                Interface.NAME: PORT1,
                Interface.TYPE: InterfaceType.OVS_INTERFACE,
                OvsDB.OVS_DB_SUBTREE: {
                    OvsDB.EXTERNAL_IDS: {"foo": "abc", "bak": 1}
                },
            },
        ]
    }
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


def test_move_ovs_system_interface_to_bond(bridge_with_ports):
    with bond_interface(BOND1, ["eth1"], create=False) as desired_state:
        desired_state[Interface.KEY].append(
            {
                Interface.NAME: BRIDGE1,
                OVSBridge.CONFIG_SUBTREE: {
                    OVSBridge.PORT_SUBTREE: [
                        {
                            OVSBridge.Port.NAME: PORT1,
                        }
                    ]
                },
            }
        )
        libnmstate.apply(desired_state)


def test_genconf_ovsdb_iface_external_ids(eth1_up):
    desired_state = {
        Interface.KEY: [
            {
                Interface.NAME: BRIDGE1,
                Interface.TYPE: InterfaceType.OVS_BRIDGE,
                OVSBridge.CONFIG_SUBTREE: {
                    OVSBridge.PORT_SUBTREE: [
                        {
                            OVSBridge.Port.NAME: PORT1,
                        },
                        {
                            OVSBridge.Port.NAME: "eth1",
                        },
                    ]
                },
                OvsDB.OVS_DB_SUBTREE: {
                    OvsDB.EXTERNAL_IDS: {"foo": "abe", "bak": 3}
                },
            },
            {
                Interface.NAME: "eth1",
                Interface.TYPE: InterfaceType.ETHERNET,
                OvsDB.OVS_DB_SUBTREE: {
                    OvsDB.EXTERNAL_IDS: {"foo": "abd", "bak": 2}
                },
            },
            {
                Interface.NAME: PORT1,
                Interface.TYPE: InterfaceType.OVS_INTERFACE,
                OvsDB.OVS_DB_SUBTREE: {
                    OvsDB.EXTERNAL_IDS: {"foo": "abc", "bak": 1}
                },
            },
        ]
    }
    with gen_conf_apply(desired_state):
        assertlib.assert_state_match(desired_state)


def test_add_port_to_ovs_br_with_controller_property(
    ovs_bridge1_with_internal_port_same_name, eth2_up
):
    libnmstate.apply(
        {
            Interface.KEY: [
                {
                    Interface.NAME: "eth2",
                    Interface.STATE: InterfaceState.UP,
                    Interface.CONTROLLER: BRIDGE1,
                }
            ]
        }
    )
    current_state = libnmstate.show()
    br_iface = None
    # The show_only() does not works well with ovs same name topology, hence
    # we use our own code.
    for iface in current_state[Interface.KEY]:
        if (
            iface[Interface.NAME] == BRIDGE1
            and iface[Interface.TYPE] == InterfaceType.OVS_BRIDGE
        ):
            br_iface = iface
            break
    br_ports = br_iface[OVSBridge.CONFIG_SUBTREE][OVSBridge.PORT_SUBTREE]
    assert br_iface[Interface.NAME] == BRIDGE1
    assert len(br_ports) == 2
    assert br_ports[0][OVSBridge.Port.NAME] == BRIDGE1
    assert br_ports[1][OVSBridge.Port.NAME] == "eth2"


def test_move_ovs_sys_iface_to_linux_bridge(bridge_with_ports):
    bridge_config = {
        LinuxBridge.OPTIONS_SUBTREE: {
            LinuxBridge.STP_SUBTREE: {
                LinuxBridge.STP.ENABLED: False,
            },
        },
        LinuxBridge.PORT_SUBTREE: [
            {
                LinuxBridge.Port.NAME: "eth1",
            }
        ],
    }
    with linux_bridge("test-linux-br0", bridge_config) as state:
        assertlib.assert_state_match(state)


def test_ovs_vlan_access_mode_with_tag_0():
    bridge = Bridge(BRIDGE1)
    bridge.add_internal_port(PORT1, ipv4_state={InterfaceIPv4.ENABLED: False})
    bridge.set_port_option(
        PORT1,
        {
            OVSBridge.Port.NAME: PORT1,
            OVSBridge.Port.VLAN_SUBTREE: {
                OVSBridge.Port.Vlan.MODE: OVSBridge.Port.Vlan.Mode.ACCESS,
                OVSBridge.Port.Vlan.TAG: 0,
            },
        },
    )
    with bridge.create() as state:
        assertlib.assert_state_match(state)

    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent(PORT1)


@pytest.fixture
def cleanup_ovs_bridge():
    yield
    libnmstate.apply(
        {
            Interface.KEY: [
                {
                    Interface.NAME: BRIDGE0,
                    Interface.STATE: InterfaceState.ABSENT,
                },
            ]
        }
    )


@pytest.mark.parametrize(
    "bond_mode",
    [
        OVSBridge.Port.LinkAggregation.Mode.ACTIVE_BACKUP,
        OVSBridge.Port.LinkAggregation.Mode.BALANCE_SLB,
        OVSBridge.Port.LinkAggregation.Mode.BALANCE_TCP,
        OVSBridge.Port.LinkAggregation.Mode.LACP,
    ],
    ids=["active-backup", "balance-slb", "balance-tcp", "lacp"],
)
def test_crate_ovs_bond(cleanup_ovs_bridge, eth1_up, eth2_up, bond_mode):
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br0
          type: ovs-bridge
          state: up
          bridge:
            port:
            - name: ovs0
            - name: bond0
              link-aggregation:
                mode: {bond_mode}
                port:
                - name: eth1
                - name: eth2
            """.format(
            bond_mode=bond_mode
        ),
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


@pytest.fixture
def ovs_service_off():
    with disable_service("openvswitch"):
        yield


def test_global_ovsdb_with_ovs_service_off(ovs_service_off):
    libnmstate.apply({OvsDB.KEY: {}})


@pytest.fixture
def ovs_br_with_4_dummy_ports_ovs_bond():
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br0
          type: ovs-bridge
          state: up
          bridge:
            port:
            - name: ovs-bond0
              link-aggregation:
                mode: balance-slb
                port:
                - name: dummy4
                - name: dummy1
                - name: dummy3
                - name: dummy2
        - name: dummy1
          type: dummy
          state: up
        - name: dummy2
          type: dummy
          state: up
        - name: dummy3
          type: dummy
          state: up
        - name: dummy4
          type: dummy
          state: up
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    yield
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br0
          type: ovs-bridge
          state: absent
        - name: dummy1
          type: dummy
          state: absent
        - name: dummy2
          type: dummy
          state: absent
        - name: dummy3
          type: dummy
          state: absent
        - name: dummy4
          type: dummy
          state: absent
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)


def test_ovs_detach_2_ports_from_4_ports_ovs_bond(
    ovs_br_with_4_dummy_ports_ovs_bond,
):
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br0
          type: ovs-bridge
          state: up
          bridge:
            port:
            - name: ovs-bond0
              link-aggregation:
                mode: balance-slb
                port:
                - name: dummy2
                - name: dummy4
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


# OpenStack use case
@pytest.mark.tier1
def test_ovs_bond_other_config_and_remove(
    cleanup_ovs_bridge, eth1_up, eth2_up
):
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br0
          type: ovs-bridge
          state: up
          bridge:
            port:
            - name: ovs0
            - name: bond0
              link-aggregation:
                mode: balance-slb
                port:
                - name: eth1
                - name: eth2
                ovs-db:
                  external_ids:
                    test_str: foo1
                    test_num: 100
                  other_config:
                    bond-miimon-interval: 100
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)

    desired_state = yaml.load(
        """---
        interfaces:
        - name: br0
          type: ovs-bridge
          state: up
          bridge:
            port:
            - name: ovs0
            - name: bond0
              link-aggregation:
                mode: balance-slb
                port:
                - name: eth1
                - name: eth2
                ovs-db: {}
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


# OpenStack use case
@pytest.mark.tier1
def test_ovs_bridge_other_config_and_remove(
    cleanup_ovs_bridge, eth1_up, eth2_up
):
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br0
          type: ovs-bridge
          state: up
          ovs-db:
            other_config:
              in-band-queue: 12
          bridge:
            port:
            - name: ovs0
            - name: bond0
              link-aggregation:
                mode: balance-slb
                port:
                - name: eth1
                - name: eth2
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br0
          type: ovs-bridge
          state: up
          ovs-db: {}
          bridge:
            port:
            - name: ovs0
            - name: bond0
              link-aggregation:
                mode: balance-slb
                port:
                - name: eth1
                - name: eth2
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


# OpenStack use case
@pytest.mark.tier1
def test_ovs_sys_iface_other_config_and_remove(
    cleanup_ovs_bridge, eth1_up, eth2_up
):
    desired_state = yaml.load(
        """---
        interfaces:
        - name: eth1
          type: ethernet
          state: up
          ovs-db:
            other_config:
              emc-insert-inv-prob: 90
        - name: br0
          type: ovs-bridge
          state: up
          bridge:
            port:
            - name: ovs0
            - name: eth1
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)

    desired_state = yaml.load(
        """---
        interfaces:
        - name: eth1
          type: ethernet
          state: up
          ovs-db: {}
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


@pytest.mark.tier1
def test_ovs_bridge_gets_local_port(port0_up):
    port0_name = port0_up[Interface.KEY][0][Interface.NAME]
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port(port0_name)

    with bridge.create() as state:
        assertlib.assert_state_match(state)
        _assert_ovs_local_port(BRIDGE1)
        assert _get_bridge_port_names(BRIDGE1) == [BRIDGE1, port0_name]

    assertlib.assert_absent(BRIDGE1)


@pytest.mark.tier1
def test_ovs_local_port_added_on_options_only_update(eth1_up):
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port(ETH1)
    bridge.set_port_option(
        ETH1,
        {
            OVSBridge.Port.VLAN_SUBTREE: {
                OVSBridge.Port.Vlan.MODE: OVSBridge.Port.Vlan.Mode.ACCESS,
                OVSBridge.Port.Vlan.TAG: 2,
            },
        },
    )
    desired_state = bridge.state
    # The local port explicitly marked as absent is not added
    desired_state[Interface.KEY].append(
        {
            Interface.NAME: BRIDGE1,
            Interface.TYPE: InterfaceType.OVS_INTERFACE,
            Interface.STATE: InterfaceState.ABSENT,
        }
    )
    options_only_bridge = Bridge(BRIDGE1)
    options_only_bridge.set_options(
        {OVSBridge.STP_SUBTREE: {OVSBridge.STP.ENABLED: True}}
    )

    try:
        libnmstate.apply(desired_state)
        assertlib.assert_state_match(desired_state)
        _assert_no_ovs_local_port(BRIDGE1)

        # No port list is specified, the existing ports are kept with their
        # settings and the missing local port is added
        options_only_bridge.apply()

        assertlib.assert_state_match(options_only_bridge.state)
        _assert_ovs_local_port(BRIDGE1)
        assert _get_bridge_port_names(BRIDGE1) == [BRIDGE1, ETH1]
        assert _get_bridge_port(_show_ovs_bridge(BRIDGE1), ETH1)[
            OVSBridge.Port.VLAN_SUBTREE
        ] == {
            OVSBridge.Port.Vlan.MODE: OVSBridge.Port.Vlan.Mode.ACCESS,
            OVSBridge.Port.Vlan.TAG: 2,
        }
    finally:
        libnmstate.apply(
            {
                Interface.KEY: [
                    {
                        Interface.NAME: BRIDGE1,
                        Interface.TYPE: InterfaceType.OVS_BRIDGE,
                        Interface.STATE: InterfaceState.ABSENT,
                    }
                ]
            }
        )
    assertlib.assert_absent(BRIDGE1)


# The name of a bridge local port is a kernel interface name, which can have
# at most 15 characters. NetworkManager rejects a longer ovs-interface name.
@pytest.mark.tier1
def test_ovs_long_bridge_name_without_local_port(eth1_up):
    long_bridge_name = "br-provider-vln1"
    assert len(long_bridge_name) == 16
    bridge = Bridge(long_bridge_name)
    bridge.add_system_port(ETH1)

    try:
        bridge.apply()
        assertlib.assert_state_match(bridge.state)
        _assert_no_ovs_local_port(long_bridge_name)
        assert _get_bridge_port_names(long_bridge_name) == [ETH1]
    finally:
        libnmstate.apply(
            {
                Interface.KEY: [
                    {
                        Interface.NAME: long_bridge_name,
                        Interface.TYPE: InterfaceType.OVS_BRIDGE,
                        Interface.STATE: InterfaceState.ABSENT,
                    }
                ]
            }
        )
    assertlib.assert_absent(long_bridge_name)


@pytest.fixture
def ovs_bridge_with_auto_create_internal_iface():
    with Bridge(BRIDGE1).create():
        yield


def test_ovs_new_internal_iface_to_bridge_with_auto_create_iface(
    ovs_bridge_with_auto_create_internal_iface,
):
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br1
          type: ovs-bridge
          state: up
          bridge:
            port:
            - name: new_ovs0
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)
    # The local port created with the bridge is kept
    _assert_ovs_local_port(BRIDGE1)


def test_ovs_replace_internal_iface_to_bridge_with_auto_create_iface(
    ovs_bridge_with_auto_create_internal_iface,
):
    desired_state = yaml.load(
        """---
        interfaces:
        - name: br1
          type: ovs-interface
          state: absent
        - name: br1
          type: ovs-bridge
          state: up
          bridge:
            port:
            - name: ovs0
        """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


# OVS netdev datapath will use TUN interface for OVS internal interface
@pytest.mark.tier1
def test_netdev_data_path(eth1_up):
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port("eth1")
    bridge.set_options({OVSBridge.Options.DATAPATH: "netdev"})
    bridge.add_internal_port(
        PORT1,
        ipv4_state={
            InterfaceIPv4.ENABLED: True,
            InterfaceIPv4.DHCP: False,
            InterfaceIPv4.ADDRESS: [
                {
                    InterfaceIPv4.ADDRESS_IP: "192.0.2.1",
                    InterfaceIPv4.ADDRESS_PREFIX_LENGTH: 24,
                }
            ],
        },
    )
    desired_state = bridge.state
    try:
        libnmstate.apply(desired_state)
        assertlib.assert_state_match(desired_state)
    finally:
        for iface in desired_state[Interface.KEY]:
            iface[Interface.STATE] = InterfaceState.ABSENT
        libnmstate.apply(desired_state)
    assertlib.assert_absent(BRIDGE0)
    assertlib.assert_absent(PORT1)


@pytest.mark.tier1
def test_allow_extra_ovs_patch_ports(ovs_bridge_with_patch_ports):
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port("eth1")
    desired_state = bridge.state
    desired_state[Interface.KEY][0][OVSBridge.CONFIG_SUBTREE][
        OVSBridge.ALLOW_EXTRA_PATCH_PORTS
    ] = True
    libnmstate.apply(desired_state)

    patch1_state = statelib.show_only((PATCH1,))

    assert patch1_state[Interface.KEY][0][Interface.CONTROLLER] == BRIDGE1


@pytest.fixture
def ovs_bridge_with_extra_ports(eth1_up, eth2_up):
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port(ETH1)
    bridge.add_system_port(ETH2)
    desired_state = bridge.state
    desired_state[Interface.KEY].append(
        {
            Interface.NAME: "dummy1",
            Interface.TYPE: InterfaceType.DUMMY,
            Interface.STATE: InterfaceState.UP,
        }
    )
    libnmstate.apply(desired_state)
    cmdlib.exec_cmd(
        f"ovs-vsctl --may-exist add-port {BRIDGE1} dummy1".split(),
        check=True,
    )
    yield
    cmdlib.exec_cmd(
        f"ovs-vsctl --if-exists del-port {BRIDGE1} dummy1".split(),
        check=True,
    )
    for iface in desired_state[Interface.KEY]:
        iface[Interface.STATE] = InterfaceState.ABSENT
    libnmstate.apply(desired_state)
    assertlib.assert_absent(BRIDGE1)
    assertlib.assert_absent("dummy1")


@pytest.mark.tier1
def test_allow_extra_ovs_bridge_ports(ovs_bridge_with_extra_ports):
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port(ETH1)
    bridge.add_system_port(ETH2)
    bridge.set_allow_extra_ports(True)
    desired_state = bridge.state

    libnmstate.apply(desired_state)

    assert _get_bridge_port_names(BRIDGE1) == [BRIDGE1, "dummy1", ETH1, ETH2]


@pytest.mark.tier1
def test_create_ovs_bridge_with_allow_extra_ports(eth1_up, eth2_up):
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port(ETH1)
    bridge.add_system_port(ETH2)

    # create the bridge with ALLOW_EXTRA_PORTS enabled,
    # which should not affect regular bridge creation
    bridge.set_allow_extra_ports(True)

    with bridge.create():
        assert _get_bridge_port_names(BRIDGE1) == [BRIDGE1, ETH1, ETH2]


@pytest.fixture
def ovs_bridge_with_geneve(bridge_with_ports):
    cmdlib.exec_cmd(
        "ovs-vsctl add-port br1 gen0 -- set interface gen0 type=geneve "
        "options:remote_ip=192.0.2.1 options:key=123".split(),
        check=True,
    )
    yield
    cmdlib.exec_cmd(
        "ovs-vsctl del-port br1 gen0".split(),
        check=True,
    )


@pytest.mark.tier1
def test_ignore_ovs_geneve_iface(ovs_bridge_with_geneve):
    cur_state = statelib.show_only(("genev_sys_6081",))
    assert (
        cur_state[Interface.KEY][0][Interface.STATE] == InterfaceState.IGNORE
    )


def test_raise_error_on_unknown_ovsdb_iface_section(bridge_with_ports):
    with pytest.raises(NmstateValueError):
        libnmstate.apply(
            {
                Interface.KEY: [
                    {
                        Interface.NAME: PORT1,
                        OvsDB.KEY: {
                            "foo": "abc",
                            "bar": "abd",
                        },
                    },
                ]
            }
        )


def test_raise_error_on_unknown_ovsdb_global_section():
    with pytest.raises(NmstateValueError):
        libnmstate.apply(
            {
                OvsDB.KEY: {
                    "foo": "abc",
                    "bar": "abd",
                },
            }
        )


def remove_ovn_state_present(state):
    for ovn_map in state.get(Ovn.BRIDGE_MAPPINGS, []):
        ovn_map.pop(Ovn.BridgeMappings.STATE, None)


@pytest.mark.tier1
@ip_monitor_assert_stable_link_up(BRIDGE1)
def test_ovs_internal_iface_link_stable(
    ovs_bridge1_with_internal_port_same_name,
):
    desired_state = ovs_bridge1_with_internal_port_same_name
    libnmstate.apply(desired_state)


@pytest.fixture
def ovs_bridge1_with_bond_as_system_iface(eth1_up, eth2_up):
    with bond_interface(BOND1, ["eth1"]):
        bridge = Bridge(BRIDGE1)
        bridge.add_system_port(BOND1)
        bridge.add_internal_port(
            BRIDGE1, ipv4_state={InterfaceIPv4.ENABLED: False}
        )
        with bridge.create() as state:
            yield state


@pytest.mark.tier1
@ip_monitor_assert_stable_link_up(BRIDGE1)
@ip_monitor_assert_stable_link_up(BOND1)
def test_ovs_system_iface_link_stable(ovs_bridge1_with_bond_as_system_iface):
    desired_state = ovs_bridge1_with_bond_as_system_iface
    libnmstate.apply(desired_state)


@pytest.fixture
def cleanup_test_bridge_afterwards():
    yield
    libnmstate.apply(
        {
            Interface.KEY: [
                {
                    Interface.NAME: BRIDGE0,
                    Interface.TYPE: InterfaceType.OVS_BRIDGE,
                    Interface.STATE: InterfaceState.ABSENT,
                }
            ]
        }
    )


# https://issues.redhat.com/browse/RHEL-93154
@pytest.mark.tier1
def test_ovsdb_recv_end_of_message(cleanup_test_bridge_afterwards):
    # This special cooked YAML just make the OVSDB query reply exactly 4096
    # bytes which fit exactly single recv/read buffer.
    # The reply to the query of the Interface table is the one being tuned,
    # it includes the local port br0 that nmstate always adds, so br0 is
    # listed explicitly. The size can be checked with the `OVSDB: recv size`
    # lines of the nmstate debug logs.
    desired_state = yaml.load(
        """---
        interfaces:
        - name: ovs1
          type: ovs-interface
          state: up
          ovs-db:
            external_ids:
              a: 1
              b: 2
              c: 3
              d: 4
              f: 400
        - name: br0
          type: ovs-interface
          state: up
        - name: br0
          type: ovs-bridge
          state: up
          bridge:
            port:
             - name: br0
             - name: ovs1
             - name: ovs2
             - name: ovs3
             - name: ovs4
             - name: ovs5
             - name: ovs6
             - name: ovs7
             - name: ovs8
             - name: ovs9
             - name: ovs10
             - name: ovs11
             - name: ovs12
             - name: ovs13
             - name: ovs14
             - name: ovs15
             - name: ovs16
            """,
        Loader=yaml.SafeLoader,
    )
    libnmstate.apply(desired_state)
    assertlib.assert_state_match(desired_state)


def test_ovn_map_to_non_exist_br():
    ovn_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net2",
                Ovn.BridgeMappings.BRIDGE: "not_exist_ovs_bridge",
                Ovn.BridgeMappings.STATE: "present",
            },
        ]
    }
    with pytest.raises(ValueError):
        libnmstate.apply({Ovn.KEY: ovn_config})


def test_ovn_map_to_absent_br(ovn_bridge_mapping_net1):
    ovn_config = {
        Ovn.BRIDGE_MAPPINGS: [
            {
                Ovn.BridgeMappings.LOCALNET: "net2",
                Ovn.BridgeMappings.BRIDGE: BRIDGE1,
                Ovn.BridgeMappings.STATE: "present",
            },
        ]
    }
    with pytest.raises(ValueError):
        libnmstate.apply(
            {
                Ovn.KEY: ovn_config,
                Interface.KEY: [
                    {
                        Interface.NAME: BRIDGE1,
                        Interface.TYPE: InterfaceType.OVS_BRIDGE,
                        Interface.STATE: InterfaceState.ABSENT,
                    }
                ],
            }
        )


@pytest.fixture
def cleanup_20480_test_bridge():
    yield
    desired_state = {Interface.KEY: []}
    for i in range(0, 15):
        iface_state = load_yaml(
            f"""
            name: br{i}
            type: ovs-bridge
            state: absent
            """
        )
        desired_state[Interface.KEY].append(iface_state)
    libnmstate.apply(desired_state)


# OVS daemon will emit EGAIN on 20480 bytes of data transmission, this test
# make sure nmstate can support so by create a OVSDB entry larger than 20480
# bytes.
# https://issues.redhat.com/browse/RHEL-121418
@pytest.mark.tier1
def test_ovs_20480_json_string_length(cleanup_20480_test_bridge):
    desired_state = {Interface.KEY: []}
    for i in range(0, 15):
        iface_state = load_yaml(
            f"""
            name: br{i}
            type: ovs-bridge
            state: up
            bridge:
              port:
              - name: ovs{i}
            ovs-db:
              external_ids:
                key0: value0
            """
        )
        for j in range(0, 255):
            iface_state[OvsDB.OVS_DB_SUBTREE][OvsDB.EXTERNAL_IDS][
                f"key{j}"
            ] = f"longlonglonglonglonglonglonglonglonglong{j}"
        desired_state[Interface.KEY].append(iface_state)
    libnmstate.apply(desired_state)


@pytest.fixture
def ovs_bridge_with_local_port(eth1_up):
    bridge = Bridge(BRIDGE1)
    bridge.add_system_port(ETH1)
    bridge.add_internal_port(BRIDGE1)
    with bridge.create() as state:
        yield state


# An OVS bridge and its local port share the same name. An interface without
# type that only sets the state refers to the bridge.
@pytest.mark.tier1
def test_ovs_bridge_state_up_without_type(ovs_bridge_with_local_port):
    libnmstate.apply(
        load_yaml(
            f"""---
            interfaces:
            - name: {BRIDGE1}
              state: up
            """
        )
    )
    assertlib.assert_state_match(ovs_bridge_with_local_port)


# An OVS bridge and its local port share the same name. An interface without
# type refers to the bridge, even if its properties, like the OVS database,
# are valid for both.
def test_ovs_bridge_ovsdb_without_type(ovs_bridge_with_local_port):
    libnmstate.apply(
        load_yaml(
            f"""---
            interfaces:
            - name: {BRIDGE1}
              ovs-db:
                external_ids:
                  foo: abc
            """
        )
    )
    for iface in statelib.show_only((BRIDGE1,))[Interface.KEY]:
        external_ids = iface.get(OvsDB.OVS_DB_SUBTREE, {}).get(
            OvsDB.EXTERNAL_IDS, {}
        )
        if iface[Interface.TYPE] == InterfaceType.OVS_BRIDGE:
            assert external_ids.get("foo") == "abc"
        else:
            assert "foo" not in external_ids


# NetworkManager brings the OVS bridge back up via its ports when only the
# bridge is deactivated.
@pytest.mark.xfail(
    raises=NmstateVerificationError,
    reason="https://issues.redhat.com/browse/RHEL-149781",
)
def test_ovs_bridge_state_down_without_type(ovs_bridge_with_local_port):
    libnmstate.apply(
        load_yaml(
            f"""---
            interfaces:
            - name: {BRIDGE1}
              state: down
            """
        )
    )
    assert not any(
        iface[Interface.TYPE] == InterfaceType.OVS_BRIDGE
        for iface in statelib.show_only((BRIDGE1,))[Interface.KEY]
    )


@pytest.fixture
def down_bridge1(bridge_with_ports):
    # Due to NM bug https://issues.redhat.com/browse/RHEL-149781 ,
    # we have to explicitly mark OVS ports down also
    libnmstate.apply(
        load_yaml(
            f"""---
        interfaces:
        - name: {BRIDGE1}
          type: ovs-bridge
          state: down
        - name: {BRIDGE1}
          type: ovs-interface
          state: down
        - name: {PORT1}
          type: ovs-interface
          state: down
        - name: eth1
          type: ethernet
          state: down"""
        )
    )
    yield


@pytest.fixture
def dummy1_up():
    with dummy_interface("dummy1"):
        yield


def test_changed_port_list_of_down_ovs_bridge(down_bridge1, dummy1_up):
    libnmstate.apply(
        load_yaml(
            f"""---
      interfaces:
        - name: {BRIDGE1}
          type: ovs-bridge
          state: up
          bridge:
            options:
              stp:
                enabled: false
            port:
              - name: dummy1"""
        )
    )

    assert _get_bridge_port_names(BRIDGE1) == [BRIDGE1, "dummy1"]
