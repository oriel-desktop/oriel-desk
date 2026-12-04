//! Being seen on the network and seeing others, through a thread of
//! mdns-sd's own.

use std::net::IpAddr;

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::sync::mpsc;

use super::Device;
use crate::protocol::endpoint::{Info, SERVICE_TYPE, id_of_service, service_name};

/// What is seen on the network.
#[derive(Debug)]
pub enum Sighting {
    Seen(Device),
    Lost(String),
}

pub struct Mdns {
    daemon: ServiceDaemon,
    id: [u8; 4],
    /// What is being advertised, to say again.
    service: Option<ServiceInfo>,
}

impl Mdns {
    pub fn new(id: [u8; 4]) -> Result<Self, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        // Android only says it is there, and does not wait to be asked.
        daemon.accept_unsolicited(true)?;
        Ok(Self {
            daemon,
            id,
            service: None,
        })
    }

    /// Starts being seen, or changes what is seen.
    pub fn advertise(&mut self, port: u16, name: &str) -> Result<(), mdns_sd::Error> {
        self.withdraw();
        let instance = service_name(self.id);
        // A name for this run alone, so that it can clash with no machine.
        let host = format!(
            "oriel-{}.local.",
            String::from_utf8_lossy(&self.id).to_lowercase()
        );
        let record = Info::encode_record(name);
        let properties = [("n", record.as_str())];
        let service = ServiceInfo::new(SERVICE_TYPE, &instance, &host, "", port, &properties[..])?
            .enable_addr_auto();
        self.daemon.register(service.clone())?;
        self.service = Some(service);
        Ok(())
    }

    /// Says again that this device is here. Android can miss a service
    /// that was there before it started looking.
    pub fn announce(&self) {
        if let Some(service) = &self.service
            && let Err(error) = self.daemon.register(service.clone())
        {
            eprintln!("oriel-share: announcing: {error}");
        }
    }

    pub fn withdraw(&mut self) {
        if let Some(service) = self.service.take() {
            let _ = self.daemon.unregister(service.get_fullname());
        }
    }

    /// Starts looking, telling of what is seen until told to stop.
    pub fn browse(&self, sightings: mpsc::UnboundedSender<Sighting>) -> Result<(), mdns_sd::Error> {
        let events = self.daemon.browse(SERVICE_TYPE)?;
        let own = String::from_utf8_lossy(&self.id).into_owned();
        tokio::spawn(async move {
            while let Ok(event) = events.recv_async().await {
                if let Some(sighting) = read_event(event)
                    && !is_own(&sighting, &own)
                    && sightings.send(sighting).is_err()
                {
                    return;
                }
            }
        });
        Ok(())
    }

    pub fn stop_browsing(&self) {
        let _ = self.daemon.stop_browse(SERVICE_TYPE);
    }
}

fn is_own(sighting: &Sighting, own: &str) -> bool {
    match sighting {
        Sighting::Seen(device) => device.id == own,
        Sighting::Lost(id) => id == own,
    }
}

/// The instance of a service's full name.
fn instance(fullname: &str) -> Option<&str> {
    fullname.split('.').next()
}

fn read_event(event: ServiceEvent) -> Option<Sighting> {
    match event {
        ServiceEvent::ServiceResolved(service) => {
            let id = id_of_service(instance(&service.fullname)?)?;
            let info = Info::decode_record(service.get_property_val_str("n")?)?;
            let address = service
                .get_addresses_v4()
                .into_iter()
                .find(|address| !IpAddr::V4(*address).is_loopback())?;
            Some(Sighting::Seen(Device {
                id,
                name: info.name.unwrap_or_default(),
                kind: info.kind,
                address: format!("{address}:{}", service.port),
            }))
        }
        ServiceEvent::ServiceRemoved(_, fullname) => {
            Some(Sighting::Lost(id_of_service(instance(&fullname)?)?))
        }
        _ => None,
    }
}
