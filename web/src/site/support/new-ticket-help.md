When raising a support ticket, please help us to help you.

If your vehicle is online, tick **Include the module summary** below and we will fetch it from the module for you. Otherwise, from the module's shell (USB terminal, web interface, App, or SSH), please type `module summary` and copy-and-paste the output into the ticket.

We can't provide much vehicle-specific support here (as there are so many vehicle types supported, and we don't have them all ourselves). Only issues related to the module, modem, firmware, etc. For vehicle-specific support, please ask in the [forums](/forum), or the developer mailing list.

The user guide is here: <https://docs.openvehicles.com/en/latest/userguide/index.html>

It is important that you update your firmware on a regular basis. Please make sure you are running the latest firmware before reporting an issue. The simplest way to update the module firmware is to connect it as a wifi client, and then use the web interface Config / Firmware / Flash-from-Web; that will show you the version you are running, as well as the version available for update. One click on 'Flash now' and the update will be downloaded and installed. Alternatively, you can download the firmware update to a file named `ovms3.bin` in the root directory of a FAT formatted SD CARD and insert the card into the module's slot - the new firmware will be updated automatically and the file renamed `ovms3.done` to signify completion. The latest version 3.x firmware can be manually downloaded from here: <http://api.openvehicles.com/firmware/ota/v3.1/main/ovms3.bin>

If you do experience a problem, or need assistance, please start by talking to other OVMS users/developers in your area. If you still can't solve the issue, then create a support ticket here. But note that it is unlikely that we can help much with connection/data issues unless you are using this api.openvehicles.com server (as we need remote access to your module to diagnose and assist with such issues).

Software issues can be reported directly to the project GitHub issue tracker here: <https://github.com/openvehicles/Open-Vehicle-Monitoring-System-3/issues>
