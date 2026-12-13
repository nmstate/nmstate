// SPDX-License-Identifier: Apache-2.0

use std::collections::{HashMap, HashSet};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer, ser::SerializeSeq,
};

use crate::{
    ErrorKind, EthernetInterface, Interface, InterfaceIdentifier,
    InterfaceState, InterfaceType, MergedInterface, NetworkStateMode,
    NmstateError, ifaces::parse_sriov_vf_naming,
};

// The max loop count for Interfaces.set_ifaces_up_priority()
// This allows interface with 4 nested levels in any order.
// To support more nested level, user could place top controller at the
// beginning of desire state
const INTERFACES_SET_PRIORITY_MAX_RETRY: u32 = 4;

// Linux IFNAMSIZ(16) minus the trailing NUL byte
const KERNEL_IFACE_NAME_MAX_LEN: usize = 15;

const COPY_MAC_ALLOWED_IFACE_TYPES: [InterfaceType; 3] = [
    InterfaceType::Bond,
    InterfaceType::LinuxBridge,
    InterfaceType::OvsInterface,
];

/// Represent a list of [Interface].
///
/// With special [serde::Deserializer] and [serde::Serializer].  When applying
/// complex nested interface(e.g. bridge over bond over vlan of eth1), the
/// supported maximum nest level is 4 like previous example.  For 5+ nested
/// level, you need to place controller interface before its ports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Interfaces {
    pub(crate) kernel_ifaces: HashMap<String, Interface>,
    pub(crate) user_ifaces: HashMap<(String, InterfaceType), Interface>,
    // The insert_order is allowing user to provided ordered interface
    // to support 5+ nested dependency.
    pub(crate) insert_order: Vec<(String, InterfaceType)>,
}

impl<'de> Deserialize<'de> for Interfaces {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut ret = Self::new();
        for iface in <Vec<Interface> as Deserialize>::deserialize(deserializer)?
        {
            if ret.is_push_key_taken(&iface) {
                log::warn!(
                    "Duplicate interface entry {:?}: last entry wins",
                    iface.name()
                );
            }
            ret.push(iface);
        }
        Ok(ret)
    }
}

impl Serialize for Interfaces {
    // Serialize is also used for verification.
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let ifaces = self.to_vec();
        let mut seq = serializer.serialize_seq(Some(ifaces.len()))?;
        for iface in ifaces {
            seq.serialize_element(iface)?;
        }
        seq.end()
    }
}

impl Interfaces {
    /// Create empty [Interfaces].
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.kernel_ifaces.is_empty() && self.user_ifaces.is_empty()
    }

    /// Extract internal interfaces to `Vec()`.
    pub fn to_vec(&self) -> Vec<&Interface> {
        let mut ifaces = Vec::new();
        for iface in self.kernel_ifaces.values() {
            ifaces.push(iface);
        }
        for iface in self.user_ifaces.values() {
            ifaces.push(iface);
        }
        ifaces.sort_unstable_by_key(|iface| (iface.name(), iface.iface_type()));
        // Use sort_by_key() instead of unstable one, do we can alphabet
        // activation order which is required to simulate the OS boot-up.
        ifaces.sort_by_key(|iface| iface.base_iface().up_priority);

        ifaces
    }

    /// Search interface based on interface name and interface type.
    /// When using [InterfaceType::Unknown], we only search kernel
    /// interface(which has presentation in kernel space).
    pub fn get_iface<'a>(
        &'a self,
        iface_name: &str,
        iface_type: InterfaceType,
    ) -> Option<&'a Interface> {
        if iface_type == InterfaceType::Unknown {
            self.kernel_ifaces.get(iface_name).or_else(|| {
                self.user_ifaces
                    .values()
                    .find(|&iface| iface.name() == iface_name)
            })
        } else if iface_type.is_userspace() {
            self.user_ifaces.get(&(iface_name.to_string(), iface_type))
        } else {
            self.kernel_ifaces.get(iface_name)
        }
    }

    pub fn remove_iface(
        &mut self,
        iface_name: &str,
        iface_type: InterfaceType,
    ) -> Option<Interface> {
        if iface_type == InterfaceType::Unknown {
            self.kernel_ifaces.remove(iface_name).or_else(|| {
                if let Some((n, t)) = self
                    .user_ifaces
                    .keys()
                    .find(|&(i, _)| i == iface_name)
                    .cloned()
                {
                    self.user_ifaces.remove(&(n, t))
                } else {
                    None
                }
            })
        } else if iface_type.is_userspace() {
            self.user_ifaces
                .remove(&(iface_name.to_string(), iface_type))
        } else {
            self.kernel_ifaces.remove(iface_name)
        }
    }

    /// Must mirror the keying of [Interfaces::push].
    pub(crate) fn is_push_key_taken(&self, iface: &Interface) -> bool {
        if iface.is_userspace() {
            self.user_ifaces
                .contains_key(&(iface.name().to_string(), iface.iface_type()))
        } else {
            self.kernel_ifaces.contains_key(iface.name())
        }
    }

    /// Append specified [Interface].
    pub fn push(&mut self, iface: Interface) {
        self.insert_order
            .push((iface.name().to_string(), iface.iface_type()));
        if iface.is_userspace() {
            self.user_ifaces
                .insert((iface.name().to_string(), iface.iface_type()), iface);
        } else {
            self.kernel_ifaces.insert(iface.name().to_string(), iface);
        }
    }

    pub(crate) fn hide_secrets(&mut self) {
        for iface in self
            .kernel_ifaces
            .values_mut()
            .chain(self.user_ifaces.values_mut())
        {
            iface.base_iface_mut().hide_secrets();
            if let Interface::MacSec(macsec_iface) = iface
                && let Some(macsec_conf) = macsec_iface.macsec.as_mut()
            {
                macsec_conf.hide_secrets();
            }
            if let Interface::Ipsec(ipsec_iface) = iface {
                ipsec_iface.hide_secrets();
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Interface> {
        self.user_ifaces.values().chain(self.kernel_ifaces.values())
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Interface> {
        self.user_ifaces
            .values_mut()
            .chain(self.kernel_ifaces.values_mut())
    }

    // Reset every present IPv6 section to a disabled state on interfaces where
    // `is_disabled` returns true.
    #[cfg(feature = "query_apply")]
    pub(crate) fn disable_ipv6_where(
        &mut self,
        is_disabled: impl Fn(&str) -> bool,
    ) {
        for iface in self.iter_mut() {
            let base = iface.base_iface_mut();
            if is_disabled(base.name.as_str())
                && let Some(ipv6_conf) = base.ipv6.as_mut()
            {
                *ipv6_conf = crate::InterfaceIpv6 {
                    enabled: false,
                    enabled_defined: true,
                    ..Default::default()
                };
            }
        }
    }

    // Not allowing changing veth peer away from ignored peer unless previous
    // peer changed from ignore to managed
    // Not allowing creating veth without peer config
    pub(crate) fn pre_ignore_check(
        &self,
        current: &Self,
        ignored_ifaces: &[(String, InterfaceType)],
    ) -> Result<(), NmstateError> {
        self.validate_change_veth_ignored_peer(current, ignored_ifaces)?;
        self.validate_new_veth_without_peer(current)?;
        Ok(())
    }

    fn ignored_kernel_iface_names(&self) -> HashSet<String> {
        let mut ret = HashSet::new();
        for iface in self.kernel_ifaces.values().filter(|i| i.is_ignore()) {
            ret.insert(iface.name().to_string());
        }
        ret
    }

    fn ignored_user_iface_name_types(
        &self,
    ) -> HashSet<(String, InterfaceType)> {
        let mut ret = HashSet::new();
        for iface in self.user_ifaces.values().filter(|i| i.is_ignore()) {
            ret.insert((iface.name().to_string(), iface.iface_type()));
        }
        ret
    }

    pub(crate) fn unify_veth_and_eth(&mut self) {
        for iface in self.kernel_ifaces.values_mut() {
            if let Interface::Ethernet(iface) = iface {
                iface.base.iface_type = InterfaceType::Ethernet;
            }
        }
        for nt in self.insert_order.as_mut_slice() {
            if nt.1 == InterfaceType::Veth {
                nt.1 = InterfaceType::Ethernet;
            }
        }
    }

    pub(crate) fn remove_ignored_ifaces(
        &mut self,
        ignored_ifaces: &[(String, InterfaceType)],
    ) {
        for (iface_name, iface_type) in ignored_ifaces {
            self.remove_iface(iface_name.as_str(), iface_type.clone());
        }

        let kernel_iface_names: HashSet<String> = HashSet::from_iter(
            ignored_ifaces
                .iter()
                .filter(|(_, t)| !t.is_userspace())
                .map(|(n, _)| n.to_string()),
        );

        // Remove ignored_iface from port list or veth peer also
        for iface in self
            .kernel_ifaces
            .values_mut()
            .chain(self.user_ifaces.values_mut())
            .filter(|i| i.is_controller())
        {
            if let Some(ports) = iface.ports() {
                let ports: HashSet<String> =
                    HashSet::from_iter(ports.iter().map(|p| p.to_string()));
                for ignore_port in kernel_iface_names.intersection(&ports) {
                    iface.remove_port(ignore_port);
                }
            }
            if iface.iface_type() == InterfaceType::Veth
                && let Interface::Ethernet(eth_iface) = iface
                && let Some(veth_conf) = eth_iface.veth.as_ref()
                && kernel_iface_names.contains(veth_conf.peer.as_str())
            {
                log::info!(
                    "Veth interface {} is holding ignored peer {}",
                    eth_iface.base.name,
                    veth_conf.peer.as_str()
                );
                eth_iface.veth = None;
            }
        }
    }

    // In memory_only mode, absent interface equal to down
    // action.
    pub(crate) fn apply_memory_only_mode(&mut self) {
        for iface in self.iter_mut().filter(|i| i.is_absent()) {
            iface.base_iface_mut().state = InterfaceState::Down;
        }
    }

    pub(crate) fn resolve_unknown_ifaces(
        &mut self,
        cur_ifaces: &Self,
    ) -> Result<(), NmstateError> {
        let mut resolved_ifaces: Vec<Interface> = Vec::new();
        for (iface_name, iface) in self.kernel_ifaces.iter() {
            if iface.iface_type() != InterfaceType::Unknown || iface.is_ignore()
            {
                continue;
            }
            if iface.is_absent() {
                for cur_iface in cur_ifaces.to_vec() {
                    if cur_iface.name() == iface_name {
                        let mut new_iface = cur_iface.clone_name_type_only();
                        new_iface.base_iface_mut().state =
                            InterfaceState::Absent;
                        resolved_ifaces.push(new_iface);
                    }
                }
            } else {
                let mut founds = Vec::new();
                for cur_iface in cur_ifaces.to_vec() {
                    if cur_iface.name() == iface_name {
                        let mut new_iface_value = serde_json::to_value(iface)?;
                        if let Some(obj) = new_iface_value.as_object_mut() {
                            obj.insert(
                                "type".to_string(),
                                serde_json::Value::String(
                                    cur_iface.iface_type().to_string(),
                                ),
                            );
                        }
                        founds.push(new_iface_value);
                    }
                }
                match founds.len() {
                    0 => {
                        let e = NmstateError::new(
                            ErrorKind::InvalidArgument,
                            format!(
                                "Failed to find unknown type interface \
                                 {iface_name} in current state"
                            ),
                        );
                        log::error!("{e}");
                        return Err(e);
                    }
                    1 => {
                        let new_iface = Interface::deserialize(&founds[0])?;
                        resolved_ifaces.push(new_iface);
                    }
                    _ => {
                        if let Some(found) = find_ovs_bridge_for_untyped_iface(
                            iface_name, &founds, self, cur_ifaces,
                        ) {
                            resolved_ifaces
                                .push(Interface::deserialize(found)?);
                            continue;
                        }
                        let e = NmstateError::new(
                            ErrorKind::InvalidArgument,
                            format!(
                                "Found 2+ interface matching desired unknown \
                                 type interface {}: {:?}",
                                iface_name, founds
                            ),
                        );
                        log::error!("{e}");
                        return Err(e);
                    }
                }
            }
        }

        for new_iface in resolved_ifaces {
            self.kernel_ifaces.remove(new_iface.name());
            self.push(new_iface);
        }
        Ok(())
    }

    fn purge_unknown_state_iface(&mut self) {
        self.user_ifaces.retain(|_, iface| {
            iface.base_iface().state != InterfaceState::Unknown
        });
        self.kernel_ifaces.retain(|_, iface| {
            iface.base_iface().state != InterfaceState::Unknown
        });

        // Clean up insert_order Vec by removing entries for interfaces that
        // were purged. The `insert_order` is used for re-ordering
        // interfaces based on their controller-port-parent relationship
        // in `set_ifaces_up_priority()`. We must maintain consistency between
        // `insert_order` and the HashMap collections to ensure proper interface
        // dependency.
        self.insert_order.retain(|(iface_name, iface_type)| {
            if iface_type.is_userspace() {
                self.user_ifaces
                    .contains_key(&(iface_name.clone(), iface_type.clone()))
            } else {
                self.kernel_ifaces.contains_key(iface_name)
            }
        });
    }

    // If any desired interface has `identifier: mac-address`:
    //  * Resolve interface.name to MAC address match interface name.
    //  * Store interface.name to interface.profile_name.
    fn resolve_mac_identifier_in_desired(
        &mut self,
        current: &Self,
    ) -> Result<(), NmstateError> {
        let mut changed_ifaces: Vec<Interface> = Vec::new();
        for iface in self.iter().filter(|i| {
            (!i.is_absent())
                && i.base_iface().identifier
                    == Some(InterfaceIdentifier::MacAddress)
                && i.base_iface().profile_name.is_none()
        }) {
            let mac_address = match iface.base_iface().mac_address.as_deref() {
                Some(m) => m.to_ascii_uppercase(),
                None => {
                    return Err(NmstateError::new(
                        ErrorKind::InvalidArgument,
                        format!(
                            "Desired interface {} has `identifier: \
                             mac-address` but not MAC address defined",
                            iface.name()
                        ),
                    ));
                }
            };
            let mut has_match = false;
            // If `permanent_mac_address` got no matches, fallback to
            // `mac_address`
            for use_permanent_addr in [true, false] {
                for cur_iface in current.kernel_ifaces.values() {
                    if iface.iface_type() != InterfaceType::Unknown
                        && iface.iface_type() != cur_iface.iface_type()
                    {
                        continue;
                    }
                    let cur_mac_addr = if use_permanent_addr {
                        cur_iface
                            .base_iface()
                            .permanent_mac_address
                            .as_deref()
                            .map(|m| m.to_ascii_uppercase())
                    } else {
                        cur_iface
                            .base_iface()
                            .mac_address
                            .as_deref()
                            .map(|m| m.to_ascii_uppercase())
                    };
                    if cur_mac_addr.as_deref() == Some(&mac_address) {
                        let mut new_iface = if iface.iface_type()
                            == InterfaceType::Unknown
                        {
                            let mut new_iface_value =
                                serde_json::to_value(iface)?;
                            if let Some(obj) = new_iface_value.as_object_mut() {
                                obj.insert(
                                    "type".to_string(),
                                    serde_json::Value::String(
                                        cur_iface.iface_type().to_string(),
                                    ),
                                );
                            }
                            Interface::deserialize(new_iface_value)?
                        } else {
                            iface.clone()
                        };
                        new_iface.base_iface_mut().profile_name =
                            Some(iface.base_iface().name.clone());
                        new_iface.base_iface_mut().name =
                            cur_iface.name().to_string();
                        changed_ifaces.push(new_iface);
                        has_match = true;
                        break;
                    }
                }
                if has_match {
                    break;
                }
            }

            if !has_match {
                return Err(NmstateError::new(
                    ErrorKind::InvalidArgument,
                    format!(
                        "Desired interface {} has `identifier: mac-address` \
                         with MAC address {mac_address}, but no interface is \
                         holding that MAC address",
                        iface.name()
                    ),
                ));
            }
        }
        for changed_iface in changed_ifaces {
            if let Some(profile_name) =
                changed_iface.base_iface().profile_name.as_deref()
            {
                self.kernel_ifaces.remove(profile_name);
            }
            self.push(changed_iface);
        }
        Ok(())
    }

    // If any desired interface has `identifier: mac-address`:
    //  * Resolve interface.name to MAC address match interface name.
    //  * Store interface.name to interface.profile_name.
    fn resolve_pci_identifier(
        &mut self,
        current: &Self,
    ) -> Result<(), NmstateError> {
        let mut name_changed_ifaces: Vec<String> = Vec::new();
        for iface in self.iter_mut().filter(|i| {
            (!i.is_absent())
                && i.base_iface().identifier
                    == Some(InterfaceIdentifier::PciAddress)
        }) {
            let pci_address = match iface.base_iface().pci_address.as_ref() {
                Some(p) => p,
                None => {
                    return Err(NmstateError::new(
                        ErrorKind::InvalidArgument,
                        format!(
                            "Desired interface {} has `identifier: \
                             pci-address` but not PCI address defined",
                            iface.name()
                        ),
                    ));
                }
            };
            if let Some(cur_iface) =
                current.kernel_ifaces.values().find(|cur_iface| {
                    cur_iface.base_iface().pci_address.as_ref()
                        == Some(pci_address)
                })
            {
                if iface.base_iface().profile_name.is_none() {
                    // Since profile name is undefined, we should set kernel
                    // name as interface name and use the original name
                    // as profile name instead.
                    // In this case, the HashMap key of `self.kernel_ifaces()`
                    // should be changed.
                    name_changed_ifaces
                        .push(iface.base_iface_mut().name.clone());
                    iface.base_iface_mut().profile_name =
                        Some(iface.base_iface_mut().name.clone());
                    iface.base_iface_mut().name = cur_iface.name().to_string();
                } else {
                    iface.base_iface_mut().name = cur_iface.name().to_string();
                }
            } else {
                return Err(NmstateError::new(
                    ErrorKind::InvalidArgument,
                    format!(
                        "Desired interface {} has `identifier: pci-address` \
                         with PCI address {pci_address}, but no interface is \
                         holding that PCI address",
                        iface.name()
                    ),
                ));
            }
        }
        for profile_name in name_changed_ifaces {
            if let Some(iface) = self.kernel_ifaces.remove(&profile_name) {
                self.push(iface);
            }
        }

        Ok(())
    }

    // If any desired interface is referring to a mac-based current interface:
    //  * Resolve interface.name to MAC address match interface name.
    //  * Store interface.name to interface.profile_name(if not define).
    fn resolve_mac_identifier_in_current(
        &mut self,
        current: &Self,
    ) -> Result<(), NmstateError> {
        let mut changed_ifaces: Vec<Interface> = Vec::new();
        for cur_iface in current.kernel_ifaces.values().filter(|i| {
            i.base_iface().identifier == Some(InterfaceIdentifier::MacAddress)
        }) {
            if let Some(profile_name) =
                cur_iface.base_iface().profile_name.as_ref()
                && let Some(des_iface) = self.kernel_ifaces.get(profile_name)
            {
                let mut new_iface = if des_iface.iface_type()
                    == InterfaceType::Unknown
                {
                    let mut new_iface_value = serde_json::to_value(des_iface)?;
                    if let Some(obj) = new_iface_value.as_object_mut() {
                        obj.insert(
                            "type".to_string(),
                            serde_json::Value::String(
                                cur_iface.iface_type().to_string(),
                            ),
                        );
                    }
                    Interface::deserialize(new_iface_value)?
                } else {
                    des_iface.clone()
                };

                new_iface.base_iface_mut().identifier =
                    Some(InterfaceIdentifier::MacAddress);
                new_iface
                    .base_iface_mut()
                    .mac_address
                    .clone_from(&cur_iface.base_iface().mac_address);
                new_iface.base_iface_mut().name = cur_iface.name().to_string();
                new_iface.base_iface_mut().profile_name =
                    Some(profile_name.to_string());
                changed_ifaces.push(new_iface);
            }
        }
        for changed_iface in changed_ifaces {
            if let Some(profile_name) =
                changed_iface.base_iface().profile_name.as_deref()
            {
                self.kernel_ifaces.remove(profile_name);
            }
            self.push(changed_iface);
        }
        Ok(())
    }

    pub(crate) fn get_iface_mut<'a>(
        &'a mut self,
        iface_name: &str,
        iface_type: InterfaceType,
    ) -> Option<&'a mut Interface> {
        if iface_type.is_userspace() {
            self.user_ifaces
                .get_mut(&(iface_name.to_string(), iface_type))
        } else {
            self.kernel_ifaces.get_mut(iface_name)
        }
    }

    pub(crate) fn set_missing_port_to_eth(&mut self) {
        let mut iface_names_to_add = Vec::new();
        for iface in
            self.kernel_ifaces.values().chain(self.user_ifaces.values())
        {
            if let Some(ports) = iface.ports() {
                for port in ports {
                    if !self.kernel_ifaces.contains_key(port) {
                        iface_names_to_add.push(port.to_string());
                    }
                }
            }
        }
        for iface_name in iface_names_to_add {
            let mut iface = EthernetInterface::default();
            iface.base.name.clone_from(&iface_name);
            log::warn!("Assuming undefined port {iface_name} as ethernet");
            self.kernel_ifaces
                .insert(iface_name, Interface::Ethernet(Box::new(iface)));
        }
    }

    pub(crate) fn set_unknown_iface_to_eth(
        &mut self,
    ) -> Result<(), NmstateError> {
        let mut new_ifaces = Vec::new();
        for iface in self.kernel_ifaces.values() {
            if let Interface::Unknown(iface) = &iface {
                log::warn!(
                    "Setting unknown type interface {} to ethernet",
                    iface.base.name.as_str()
                );
                let iface_value = match serde_json::to_value(iface) {
                    Ok(mut v) => {
                        if let Some(v) = v.as_object_mut() {
                            v.insert(
                                "type".to_string(),
                                serde_json::Value::String(
                                    "ethernet".to_string(),
                                ),
                            );
                        }
                        v
                    }
                    Err(e) => {
                        return Err(NmstateError::new(
                            ErrorKind::Bug,
                            format!(
                                "BUG: Failed to convert {iface:?} to \
                                 serde_json value: {e}"
                            ),
                        ));
                    }
                };
                match EthernetInterface::deserialize(&iface_value) {
                    Ok(i) => new_ifaces.push(i),
                    Err(e) => {
                        return Err(NmstateError::new(
                            ErrorKind::InvalidArgument,
                            format!(
                                "Invalid property for ethernet interface: {e}"
                            ),
                        ));
                    }
                }
            }
        }
        for iface in new_ifaces {
            self.kernel_ifaces.insert(
                iface.base.name.to_string(),
                Interface::Ethernet(Box::new(iface)),
            );
        }
        Ok(())
    }

    pub(crate) fn clone_name_type_only(&self) -> Self {
        let mut ret = Self::new();

        for iface in self.to_vec() {
            ret.push(iface.clone_name_type_only())
        }
        ret
    }

    /// In gen_conf mode, for interface with `identifier: mac-address`
    /// cannot resolve to real kernel interface name. So treat `interface.name`
    /// as kernel name and also store that as profile name.
    pub(crate) fn handle_gen_conf_mac_identifer(&mut self) {
        for iface in self.kernel_ifaces.values_mut().filter(|i| i.is_up()) {
            if iface.base_iface().identifier.as_ref()
                == Some(&InterfaceIdentifier::MacAddress)
                && iface.base_iface().profile_name.is_none()
            {
                iface.base_iface_mut().profile_name =
                    Some(iface.name().to_string());
            }
        }
    }
}

fn is_opt_str_empty(opt_string: &Option<String>) -> bool {
    if let Some(s) = opt_string {
        s.is_empty()
    } else {
        true
    }
}

// When merging desire interface with current, we perform actions in the order
// of:
//  * Actions that might alter the results of follow-up actions:
//    `MergedInterface.pre_inter_ifaces_process()`
//  * Actions required the knowledge of multiple interfaces:
//    `MergedInterfaces.process()` # For example, mark changed port as changed
//    and complex controller/port # validation
//  * Actions required both the knowledge of desired and current of single
//    interface: `MergedInterface.post_inter_ifaces_process()`. # Validations
//    after controller/port information are ready.
//  * Actions self-contained of each `Interface` -- `Interface.sanitize()`. #
//    Self clean up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MergedInterfaces {
    pub(crate) kernel_ifaces: HashMap<String, MergedInterface>,
    pub(crate) user_ifaces: HashMap<(String, InterfaceType), MergedInterface>,
    pub(crate) insert_order: Vec<(String, InterfaceType)>,
    pub(crate) ignored_ifaces: Vec<(String, InterfaceType)>,
    pub(crate) memory_only: bool,
    pub(crate) mode: NetworkStateMode,
    pub(crate) iface_name_search: InterfaceNameSearch,
}

impl MergedInterfaces {
    // The gen_conf mode will do extra stuff:
    //  * Set unknown interface as ethernet instead of raising failure.
    //  * Set unknown port as ethernet instead of raising failure.
    pub(crate) fn new(
        mut desired: Interfaces,
        mut current: Interfaces,
        mode: NetworkStateMode,
        memory_only: bool,
    ) -> Result<Self, NmstateError> {
        let mut merged_kernel_ifaces: HashMap<String, MergedInterface> =
            HashMap::new();
        let mut merged_user_ifaces: HashMap<
            (String, InterfaceType),
            MergedInterface,
        > = HashMap::new();

        desired.unify_veth_and_eth();
        current.unify_veth_and_eth();

        desired.purge_unknown_state_iface();

        if mode == NetworkStateMode::GenerateConfig {
            desired.set_unknown_iface_to_eth()?;
            desired.set_missing_port_to_eth();
            desired.handle_gen_conf_mac_identifer();
        } else {
            // SRIOV VF might not exist in pre-apply current, hence
            // we do not resolve SRIOV refer for gen_diff() call.
            if mode != NetworkStateMode::GenerateDiff {
                desired.resolve_sriov_reference(&current)?;
            }
            desired.resolve_mac_identifier_in_current(&current)?;
            desired.resolve_pci_identifier(&current)?;
            desired.resolve_unknown_ifaces(&current)?;
            desired.resolve_mac_identifier_in_desired(&current)?;
            desired.resolve_alt_name_reference_in_desired(&current)?;
        }

        desired.auto_managed_controller_ports(&current);

        let ignored_ifaces = get_ignored_ifaces(&desired, &current);
        desired.pre_ignore_check(&current, ignored_ifaces.as_slice())?;

        if memory_only {
            desired.apply_memory_only_mode();
        }

        for (iface_name, iface_type) in ignored_ifaces.as_slice() {
            log::info!("Ignoring interface {iface_name} type {iface_type}");
        }

        desired.remove_ignored_ifaces(ignored_ifaces.as_slice());
        current.remove_ignored_ifaces(ignored_ifaces.as_slice());

        for (iface_name, des_iface) in desired
            .kernel_ifaces
            .drain()
            .chain(desired.user_ifaces.drain().map(|((n, _), i)| (n, i)))
        {
            let merged_iface = MergedInterface::new(
                Some(des_iface.clone()),
                current.remove_iface(&iface_name, des_iface.iface_type()),
            )?;
            if merged_iface.merged.is_userspace() {
                merged_user_ifaces.insert(
                    (
                        merged_iface.merged.name().to_string(),
                        merged_iface.merged.iface_type(),
                    ),
                    merged_iface,
                );
            } else {
                merged_kernel_ifaces.insert(
                    merged_iface.merged.name().to_string(),
                    merged_iface,
                );
            }
        }

        // Interfaces only exists in current
        for cur_iface in current
            .kernel_ifaces
            .drain()
            .chain(current.user_ifaces.drain().map(|((n, _), i)| (n, i)))
            .map(|(_, i)| i)
        {
            let merged_iface = MergedInterface::new(None, Some(cur_iface))?;
            if merged_iface.merged.is_userspace() {
                merged_user_ifaces.insert(
                    (
                        merged_iface.merged.name().to_string(),
                        merged_iface.merged.iface_type(),
                    ),
                    merged_iface,
                );
            } else {
                merged_kernel_ifaces.insert(
                    merged_iface.merged.name().to_string(),
                    merged_iface,
                );
            }
        }
        let iface_name_search =
            InterfaceNameSearch::new(merged_kernel_ifaces.values());
        let mut ret = Self {
            kernel_ifaces: merged_kernel_ifaces,
            user_ifaces: merged_user_ifaces,
            insert_order: desired.insert_order,
            ignored_ifaces,
            memory_only,
            mode,
            iface_name_search,
        };

        ret.process()?;

        Ok(ret)
    }

    pub(crate) fn get_iface<'a>(
        &'a self,
        iface_name: &str,
        iface_type: InterfaceType,
    ) -> Option<&'a MergedInterface> {
        if iface_type == InterfaceType::Unknown {
            self.kernel_ifaces.get(iface_name).or_else(|| {
                self.user_ifaces
                    .values()
                    .find(|&iface| iface.merged.name() == iface_name)
            })
        } else if iface_type.is_userspace() {
            self.user_ifaces.get(&(iface_name.to_string(), iface_type))
        } else {
            self.kernel_ifaces.get(iface_name)
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &MergedInterface> {
        self.user_ifaces.values().chain(self.kernel_ifaces.values())
    }

    pub(crate) fn iter_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut MergedInterface> {
        self.user_ifaces
            .values_mut()
            .chain(self.kernel_ifaces.values_mut())
    }

    // Contains all the smart modifications, validations among interfaces
    fn process(&mut self) -> Result<(), NmstateError> {
        // Must run before the allow-extra-ports processing, which removes
        // from the current state any port missing in the desired port list.
        self.ensure_ovs_local_port()?;
        self.process_allow_extra_ovs_patch_ports_for_apply();
        self.process_allow_extra_bridge_ports_for_apply();
        self.apply_copy_mac_from()?;
        self.validate_hsr_mac()?;
        self.copy_hsr_mac()?;
        self.validate_controller_and_port_list_confliction()?;
        self.resolve_port_name_ref()?;
        self.resolve_parent_name_ref()?;
        self.handle_changed_ports()?;
        self.resolve_port_iface_controller_type()?;
        self._set_up_priority()?;
        self.check_overbook_ports()?;
        self.check_infiniband_as_ports()?;
        self.mark_orphan_interface_as_absent()?;
        self.process_veth_peer_changes()?;
        self.validate_dispatch_script_has_no_checkpoint()?;
        self.validate_alt_names()?;
        let gen_conf_mode = self.mode == NetworkStateMode::GenerateConfig;
        for iface in self
            .kernel_ifaces
            .values_mut()
            .chain(self.user_ifaces.values_mut())
            .filter(|i| i.is_changed())
        {
            iface.post_inter_ifaces_process(gen_conf_mode)?;
        }
        Ok(())
    }

    fn _set_up_priority(&mut self) -> Result<(), NmstateError> {
        for _ in 0..INTERFACES_SET_PRIORITY_MAX_RETRY {
            if self.set_ifaces_up_priority() {
                return Ok(());
            }
        }
        log::error!(
            "Failed to set up priority: please order the interfaces in desire \
             state to place controller before its ports"
        );
        Err(NmstateError::new(
            ErrorKind::InvalidArgument,
            "Failed to set up priority: nmstate only support nested interface \
             up to 4 levels. To support more nest level, please order the \
             interfaces in desire state to place controller before its ports"
                .to_string(),
        ))
    }

    fn process_allow_extra_bridge_ports_for_apply(&mut self) {
        for merged_iface in self
            .iter_mut()
            .filter(|mi| mi.desired.as_ref().map(|i| i.is_up()) == Some(true))
        {
            merged_iface.process_allow_extra_bridge_ports();
        }
    }

    fn ensure_ovs_local_port(&mut self) -> Result<(), NmstateError> {
        // For each OVS bridge that is getting the local port: (the bridge name,
        // the ports attached to the bridge via their `controller` property,
        // whether the local port is already attached to the bridge).
        let mut to_inject: Vec<(String, Vec<String>, bool)> = Vec::new();
        for iface in self.user_ifaces.values().filter(|i| {
            i.is_desired()
                && i.merged.is_up()
                && i.merged.iface_type() == InterfaceType::OvsBridge
        }) {
            let br_name = iface.merged.name();
            // Ignored kernel interfaces have already been removed. Do not
            // recreate them as local ports.
            if self.ignored_ifaces.iter().any(|(name, iface_type)| {
                name == br_name && !iface_type.is_userspace()
            }) {
                continue;
            }
            // Port names are not resolved yet, so the interface with the
            // bridge name can also be referred to by its profile name or
            // alternative name.
            let is_br_name = |p: &str| {
                p == br_name || self.iface_name_search.get(p).contains(&br_name)
            };
            // Whether the bridge already has a port with its own name
            let ports = iface.merged.ports().unwrap_or_default();
            let has_local_port = ports.iter().any(|p| is_br_name(p));
            let same_name_iface = self.kernel_ifaces.get(br_name);
            if has_local_port {
                if let Some(reason) = same_name_iface
                    .and_then(|i| not_ovs_internal_iface_reason(&i.merged))
                {
                    warn_ovs_local_port_not_added(br_name, &reason);
                }
                continue;
            }
            // Checking for any state other than up also covers absent in
            // memory-only mode, which has already been turned into down.
            if same_name_iface
                .is_some_and(|i| i.is_desired() && !i.merged.is_up())
            {
                if ports.is_empty() {
                    let e = NmstateError::new(
                        ErrorKind::InvalidArgument,
                        format!(
                            "OVS bridge {br_name} has no ports and the \
                             interface with the bridge name is marked as \
                             absent or down, so its local port cannot be \
                             added. Please add a port to the bridge"
                        ),
                    );
                    log::error!("{e}");
                    return Err(e);
                }
                warn_ovs_local_port_not_added(
                    br_name,
                    "the interface with the bridge name is marked as absent \
                     or down",
                );
                continue;
            }
            if let Some(reason) = same_name_iface
                .and_then(|i| ovs_local_port_blocked_reason(i, br_name))
            {
                warn_ovs_local_port_not_added(br_name, &reason);
                continue;
            }
            // The interface with the bridge name might not exist yet, for
            // example an OVS internal interface to be created as port of
            // another OVS bridge.
            if let Some(other_ctrl) = self.iter().find(|i| {
                i.merged.is_up()
                    && i.merged
                        .ports()
                        .is_some_and(|p| p.iter().any(|p| is_br_name(p)))
            }) {
                warn_ovs_local_port_not_added(
                    br_name,
                    &format!(
                        "the bridge name is listed as port of controller '{}'",
                        other_ctrl.merged.name()
                    ),
                );
                continue;
            }
            if br_name.len() > KERNEL_IFACE_NAME_MAX_LEN {
                if ports.is_empty() {
                    let e = NmstateError::new(
                        ErrorKind::InvalidArgument,
                        format!(
                            "OVS bridge {br_name} has no ports and its name \
                             is longer than {KERNEL_IFACE_NAME_MAX_LEN} \
                             characters, so its local port cannot be created. \
                             Please add a port or use a shorter bridge name"
                        ),
                    );
                    log::error!("{e}");
                    return Err(e);
                }
                warn_ovs_local_port_not_added(
                    br_name,
                    &format!(
                        "the bridge name is longer than \
                         {KERNEL_IFACE_NAME_MAX_LEN} characters, which is not \
                         valid for a kernel interface"
                    ),
                );
                continue;
            }
            // When the desired state omits the port list, it gets filled in.
            // Include the ports attached via their `controller` property, as
            // they would otherwise be missing from the list.
            let ctrl_prop_ports =
                if iface.desired.as_ref().and_then(|i| i.ports()).is_none() {
                    self.get_ports_attached_via_ctrl_prop(br_name, &ports)
                } else {
                    Vec::new()
                };
            let is_existing_port = match iface
                .current
                .as_ref()
                .map(|c| c.ports().unwrap_or_default().contains(&br_name))
            {
                Some(true) => {
                    log::info!(
                        "Keeping local port {br_name} of OVS bridge \
                         {br_name}, which is missing in the desired port list"
                    );
                    true
                }
                Some(false) => {
                    log::warn!(
                        "OVS bridge {br_name} is missing the local port. \
                         Adding it to avoid connectivity problems."
                    );
                    false
                }
                None => {
                    log::info!(
                        "Adding local port {br_name} to new OVS bridge \
                         {br_name}"
                    );
                    false
                }
            };
            to_inject.push((
                br_name.to_string(),
                ctrl_prop_ports,
                is_existing_port,
            ));
        }
        for (br_name, ctrl_prop_ports, is_existing_port) in to_inject {
            if let Some(iface) = self
                .user_ifaces
                .get_mut(&(br_name.clone(), InterfaceType::OvsBridge))
            {
                iface.add_local_port(&ctrl_prop_ports);
                // The generated port is a literal kernel interface name,
                // not a profile or alternative name reference.
                self.iface_name_search.kernel_nics.insert(br_name.clone());
            }
            // An existing local port is not attached by this apply, so
            // `handle_changed_ports()` does not include it. Apply it along
            // with its bridge anyway, so that its profile gets the same
            // persistence of the bridge one. Otherwise, after a memory-only
            // apply followed by a persistent one, the local port would be lost
            // on reboot. OVS defines the local port as the internal interface
            // with the bridge name. The checks above ensure that the interface
            // with this name is an OVS internal interface already attached to
            // the bridge.
            if is_existing_port
                && let Some(local_port) = self.kernel_ifaces.get_mut(&br_name)
                && !local_port.is_changed()
            {
                self.insert_order
                    .push((br_name.clone(), InterfaceType::OvsInterface));
                local_port.apply_ctrller_change(
                    br_name,
                    Some(InterfaceType::OvsBridge),
                    InterfaceState::Up,
                )?;
            }
        }

        Ok(())
    }

    // Desired interfaces with `controller` set to the specified OVS bridge,
    // excluding its local port and the ones already in `ports`.
    fn get_ports_attached_via_ctrl_prop(
        &self,
        br_name: &str,
        ports: &[&str],
    ) -> Vec<String> {
        let mut ret: Vec<String> = self
            .kernel_ifaces
            .values()
            .filter(|i| {
                let des_ctrl = i
                    .desired
                    .as_ref()
                    .and_then(|d| d.base_iface().controller.as_deref());
                des_ctrl == Some(br_name)
                    && i.merged.is_up()
                    && i.merged.name() != br_name
                    && !ports.contains(&i.merged.name())
            })
            .map(|i| i.merged.name().to_string())
            .collect();
        ret.sort_unstable();
        ret
    }

    fn apply_copy_mac_from(&mut self) -> Result<(), NmstateError> {
        let mut pending_changes: HashMap<String, String> = HashMap::new();
        for (iface_name, merged_iface) in self.kernel_ifaces.iter() {
            if !merged_iface.is_desired()
                || !COPY_MAC_ALLOWED_IFACE_TYPES
                    .contains(&merged_iface.merged.iface_type())
            {
                continue;
            }
            if let Some(src_iface_name) =
                &merged_iface.merged.base_iface().copy_mac_from
            {
                let resolved_name = if let Some((pf_name, vf_id)) =
                    parse_sriov_vf_naming(src_iface_name)?
                {
                    resolve_sriov_vf_name(
                        &self.kernel_ifaces,
                        src_iface_name,
                        pf_name,
                        vf_id,
                        iface_name,
                    )?
                } else {
                    src_iface_name.clone()
                };
                let src_iface_name = &resolved_name;
                let kernel_names = self.iface_name_search.get(src_iface_name);
                if kernel_names.len() > 1 {
                    let e = NmstateError::new(
                        ErrorKind::InvalidArgument,
                        format!(
                            "copy-mac-from {src_iface_name} of iface \
                             {iface_name} matches multiple interfaces"
                        ),
                    );
                    log::error!("{e}");
                    return Err(e);
                }
                if let Some(src_iface) = kernel_names
                    .first()
                    .and_then(|n| self.kernel_ifaces.get(*n))
                    .map(|i| &i.merged)
                {
                    if !is_opt_str_empty(
                        &src_iface.base_iface().permanent_mac_address,
                    ) {
                        if let Some(mac) = src_iface
                            .base_iface()
                            .permanent_mac_address
                            .as_ref()
                        {
                            pending_changes.insert(
                                iface_name.to_string(),
                                mac.to_string(),
                            );
                        }
                    } else if !is_opt_str_empty(
                        &src_iface.base_iface().mac_address,
                    ) {
                        if let Some(mac) =
                            src_iface.base_iface().mac_address.as_ref()
                        {
                            pending_changes.insert(
                                iface_name.to_string(),
                                mac.to_string(),
                            );
                        }
                    } else {
                        let e = NmstateError::new(
                            ErrorKind::InvalidArgument,
                            format!(
                                "Failed to find mac address of interface \
                                 {src_iface_name} for copy-mac-from of iface \
                                 {iface_name}"
                            ),
                        );
                        log::error!("{e}");
                        return Err(e);
                    }
                } else {
                    let e = NmstateError::new(
                        ErrorKind::InvalidArgument,
                        format!(
                            "Failed to find interface {src_iface_name} for \
                             copy-mac-from of iface {iface_name}"
                        ),
                    );
                    log::error!("{e}");
                    return Err(e);
                }
            }
        }
        for (iface_name, mac) in pending_changes.drain() {
            if let Some(iface) = self.kernel_ifaces.get_mut(&iface_name) {
                iface.set_copy_from_mac(mac);
            }
        }
        Ok(())
    }
}

fn resolve_sriov_vf_name(
    kernel_ifaces: &HashMap<String, MergedInterface>,
    src_iface_name: &str,
    pf_name: &str,
    vf_id: u32,
    iface_name: &str,
) -> Result<String, NmstateError> {
    if let Some(mi) = kernel_ifaces.get(pf_name)
        && let Some(Interface::Ethernet(eth)) = mi.current.as_ref()
        && let Some(eth_config) = eth.ethernet.as_ref()
        && let Some(sriov) = eth_config.sr_iov.as_ref()
        && let Some(vfs) = sriov.vfs.as_ref()
        && let Some(vf) = vfs.iter().find(|vf| vf.id == vf_id)
        && !vf.iface_name.is_empty()
    {
        log::info!(
            "SR-IOV VF copy-mac-from {} resolved to {}",
            src_iface_name,
            vf.iface_name
        );
        Ok(vf.iface_name.clone())
    } else {
        let e = NmstateError::new(
            ErrorKind::InvalidArgument,
            format!(
                "Failed to resolve SR-IOV VF interface name {src_iface_name} \
                 for copy-mac-from of iface {iface_name}"
            ),
        );
        log::error!("{e}");
        Err(e)
    }
}

impl MergedInterfaces {
    // Unlike orphan check in `apply_ctrller_change()`, this function is for
    // orphan interface without controller.
    fn mark_orphan_interface_as_absent(&mut self) -> Result<(), NmstateError> {
        let gone_ifaces: Vec<String> = self
            .kernel_ifaces
            .values()
            .filter(|i| {
                // User can still have VLAN over ethernet even ethernet is
                // marked as absent.
                // For veth, it is hard for us to know whether absent action
                // delete it not, hence treat it as ethernet.
                i.is_changed()
                    && i.merged.is_absent()
                    && i.merged.iface_type() != InterfaceType::Ethernet
            })
            .map(|i| i.merged.name().to_string())
            .collect();

        // OvsInterface is already checked by `apply_ctrller_change()`.
        for iface in self.kernel_ifaces.values_mut().filter(|i| {
            i.merged.is_up()
                && i.merged.iface_type() != InterfaceType::OvsInterface
        }) {
            if let Some(parent) = iface.merged.parent()
                && gone_ifaces.iter().any(|i| i == parent)
            {
                if iface.is_desired() && iface.merged.is_up() {
                    return Err(NmstateError::new(
                        ErrorKind::InvalidArgument,
                        format!(
                            "Interface {} cannot be in up state as its parent \
                             {parent} has been marked as absent",
                            iface.merged.name(),
                        ),
                    ));
                }
                log::info!(
                    "Marking interface {} as absent as its parent {} is so",
                    iface.merged.name(),
                    parent
                );
                iface.mark_as_absent();
            }
        }
        Ok(())
    }

    // Use kernel interface name first, then fallback to profile name
    // Raise error when referring to a profile name has multiple interfaces.
    fn resolve_parent_name_ref(&mut self) -> Result<(), NmstateError> {
        let iface_name_search = &self.iface_name_search;
        for iface in self.kernel_ifaces.values_mut() {
            let des_iface = if let Some(d) = iface.desired.as_mut() {
                d
            } else {
                continue;
            };
            if !des_iface.is_up() {
                continue;
            }
            let parent = if let Some(p) = des_iface.parent() {
                p
            } else {
                continue;
            };

            let for_apply = if let Some(i) = iface.for_apply.as_mut() {
                i
            } else {
                continue;
            };
            let for_verify = if let Some(i) = iface.for_verify.as_mut() {
                i
            } else {
                continue;
            };

            let kernel_names = iface_name_search.get(parent);

            // Prefer kernel name as port name
            if kernel_names.contains(&parent) {
                continue;
            }
            if kernel_names.len() > 1 {
                return Err(NmstateError::new(
                    ErrorKind::InvalidArgument,
                    format!(
                        "Interface {} ({}) defined with parent {} but \
                         multiple interfaces are sharing the this profile name",
                        des_iface.name(),
                        des_iface.iface_type(),
                        parent,
                    ),
                ));
            } else if let Some(kernel_name) = kernel_names.first() {
                des_iface.change_parent_name(kernel_name);
                for_apply.change_parent_name(kernel_name);
                for_verify.change_parent_name(kernel_name);
                iface.merged.change_parent_name(kernel_name);
            } else {
                // This function is not responsible to validate whether
                // port interface exists or not. For example,
                // gen_diff() do not need to validate whether interface
                // exist or not.
                // Please do not raise error here.
            }
        }
        Ok(())
    }
}

// Reason why an interface holding the bridge name cannot be the local port,
// which has to be a plain OVS internal interface.
fn not_ovs_internal_iface_reason(iface: &Interface) -> Option<String> {
    match iface {
        Interface::OvsInterface(o) if o.patch.is_some() => Some(
            "the bridge name is used by an OVS patch interface".to_string(),
        ),
        Interface::OvsInterface(o) if o.dpdk.is_some() => {
            Some("the bridge name is used by an OVS DPDK interface".to_string())
        }
        Interface::OvsInterface(_) => None,
        _ => Some(format!(
            "the bridge name is used by an interface of type {}",
            iface.iface_type()
        )),
    }
}

// Reason why the interface holding the bridge name prevents us from adding
// the local port.
fn ovs_local_port_blocked_reason(
    iface: &MergedInterface,
    br_name: &str,
) -> Option<String> {
    not_ovs_internal_iface_reason(&iface.merged).or_else(|| {
        match iface.merged.base_iface().controller.as_deref() {
            Some(ctrl) if ctrl != br_name => Some(format!(
                "the OVS interface with the bridge name is attached to \
                 controller '{ctrl}'"
            )),
            _ => None,
        }
    })
}

fn warn_ovs_local_port_not_added(br_name: &str, reason: &str) {
    log::warn!(
        "Not adding local port {br_name} to OVS bridge {br_name}: {reason}. \
         The bridge might have connectivity problems"
    );
}

// An OVS bridge and its local port share the same name. `bridge` is not a
// property of OVS interfaces, so an untyped interface holding it can only
// refer to the OVS bridge. Otherwise, the interface is ambiguous when the other
// match is the local port of the bridge. Before the local port was added
// automatically, an untyped interface with the bridge name often matched only
// the bridge, so resolve it to the bridge for backward compatibility. Neither
// applies when the bridge is already in the desired state.
fn find_ovs_bridge_for_untyped_iface<'a>(
    iface_name: &str,
    candidates: &'a [serde_json::Value],
    des_ifaces: &Interfaces,
    cur_ifaces: &Interfaces,
) -> Option<&'a serde_json::Value> {
    let is_type = |c: &serde_json::Value, iface_type: InterfaceType| {
        c.get("type").and_then(|t| t.as_str())
            == Some(iface_type.to_string().as_str())
    };
    let mut br_candidates = candidates
        .iter()
        .filter(|c| is_type(c, InterfaceType::OvsBridge));
    let br_candidate = br_candidates.next()?;
    if br_candidates.next().is_some()
        || !candidates.iter().all(|c| {
            is_type(c, InterfaceType::OvsBridge)
                || is_type(c, InterfaceType::OvsInterface)
        })
    {
        return None;
    }
    if des_ifaces
        .get_iface(iface_name, InterfaceType::OvsBridge)
        .is_some()
    {
        return None;
    }
    if br_candidate.get("bridge").is_some() {
        return Some(br_candidate);
    }
    let has_local_port = cur_ifaces
        .get_iface(iface_name, InterfaceType::OvsBridge)
        .and_then(|i| i.ports())
        .is_some_and(|ports| ports.contains(&iface_name));
    if !has_local_port {
        return None;
    }
    log::warn!(
        "Interface {iface_name} without type matches both the OVS bridge and \
         its local port. Applying it to the OVS bridge for backward \
         compatibility. Please specify the type: ovs-bridge for the bridge or \
         ovs-interface for the local port"
    );
    Some(br_candidate)
}

// Special cases:
//  * Inherit the ignore state from current if desire not mentioned in interface
//    section
//  * Return Vec<> has all InterfaceType::Veth is converted to
//    InterfaceType::Ethernet
fn get_ignored_ifaces(
    desired: &Interfaces,
    current: &Interfaces,
) -> Vec<(String, InterfaceType)> {
    let mut ignored_kernel_ifaces = desired.ignored_kernel_iface_names();
    let mut ignored_user_ifaces = desired.ignored_user_iface_name_types();
    let desired_kernel_ifaces: HashSet<String> = desired
        .kernel_ifaces
        .values()
        .filter(|i| !i.is_ignore())
        .map(|i| i.name().to_string())
        .collect();
    let desired_user_ifaces: HashSet<(String, InterfaceType)> = desired
        .user_ifaces
        .values()
        .filter(|i| !i.is_ignore())
        .map(|i| (i.name().to_string(), i.iface_type()))
        .collect();

    for iface_name in current.ignored_kernel_iface_names().drain() {
        if !desired_kernel_ifaces.contains(&iface_name) {
            ignored_kernel_ifaces.insert(iface_name);
        }
    }
    for (iface_name, iface_type) in
        current.ignored_user_iface_name_types().drain()
    {
        if !desired_user_ifaces
            .contains(&(iface_name.clone(), iface_type.clone()))
        {
            ignored_user_ifaces.insert((iface_name, iface_type));
        }
    }

    let mut ignored_ifaces: Vec<(String, InterfaceType)> =
        ignored_user_ifaces.drain().collect();

    for iface_name in ignored_kernel_ifaces {
        if let Some(iface) = desired
            .kernel_ifaces
            .get(&iface_name)
            .or_else(|| current.kernel_ifaces.get(&iface_name))
        {
            let iface_type = match iface.iface_type() {
                InterfaceType::Veth => InterfaceType::Ethernet,
                t => t,
            };
            ignored_ifaces.push((iface_name, iface_type));
        }
    }

    ignored_ifaces
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InterfaceNameSearch {
    kernel_nics: HashSet<String>,
    profile_2_kernel: HashMap<String, Vec<String>>,
    alt_name_2_kernel: HashMap<String, String>,
}

impl InterfaceNameSearch {
    pub(crate) fn new<'a, T>(merged_ifaces: T) -> Self
    where
        T: Iterator<Item = &'a MergedInterface> + Clone,
    {
        let mut kernel_nics: HashSet<String> = HashSet::new();

        for iface in merged_ifaces.clone() {
            if let Some(cur_iface) = iface.current.as_ref() {
                // Existing kernel interface
                kernel_nics.insert(cur_iface.name().to_string());
            } else if let Some(des_iface) = iface.desired.as_ref() {
                // Creating new kernel interface
                if des_iface.base_iface().identifier.as_ref()
                    != Some(&InterfaceIdentifier::MacAddress)
                    && des_iface.is_up()
                {
                    kernel_nics.insert(des_iface.name().to_string());
                }
            }
        }

        let mut profile_2_kernel: HashMap<String, Vec<String>> = HashMap::new();
        for iface in merged_ifaces.clone() {
            let base_iface = iface.merged.base_iface();
            if let Some(profile_name) = base_iface.profile_name.as_deref() {
                profile_2_kernel
                    .entry(profile_name.to_string())
                    .or_default()
                    .push(base_iface.name.to_string());
            }
        }

        let mut alt_name_2_kernel: HashMap<String, String> = HashMap::new();
        for iface in merged_ifaces.clone().filter(|i| i.merged.is_up()) {
            let base_iface = iface.merged.base_iface();
            if let Some(alt_names) = base_iface.alt_names.as_deref() {
                for alt_name in alt_names.iter().filter(|a| !a.is_absent()) {
                    alt_name_2_kernel.insert(
                        alt_name.name.to_string(),
                        base_iface.name.to_string(),
                    );
                }
            }
        }

        Self {
            kernel_nics,
            profile_2_kernel,
            alt_name_2_kernel,
        }
    }

    /// Search interface kernel name by specified name:
    ///  * Kernel interface name
    ///  * Kernel alternative name
    ///  * Profile name. Because profile name can be duplicate among interfaces,
    ///    return all matches.
    pub(crate) fn get<'a>(&'a self, name: &str) -> Vec<&'a str> {
        if let Some(n) = self
            .kernel_nics
            .get(name)
            .or_else(|| self.alt_name_2_kernel.get(name))
        {
            vec![n]
        } else if let Some(nics) = self.profile_2_kernel.get(name) {
            nics.iter().map(|s| s.as_str()).collect()
        } else {
            Vec::new()
        }
    }
}
