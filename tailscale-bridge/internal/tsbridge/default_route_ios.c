//go:build ios && cgo

#include <Network/Network.h>
#include <dispatch/dispatch.h>
#include <stdbool.h>
#include <string.h>

extern void icebowTsnetOnPathUpdate(const char *ifName, int satisfied);

static nw_path_monitor_t icebow_path_monitor = NULL;

void icebow_tsnet_start_path_monitor(void) {
	if (icebow_path_monitor != NULL) {
		return;
	}
	dispatch_queue_t q = dispatch_queue_create("icebow.tsnet.netmon", DISPATCH_QUEUE_SERIAL);
	nw_path_monitor_t mon = nw_path_monitor_create();
	if (mon == NULL || q == NULL) {
		return;
	}
	icebow_path_monitor = mon;
	nw_path_monitor_set_queue(mon, q);
	nw_path_monitor_set_update_handler(mon, ^(nw_path_t path) {
		nw_path_status_t st = nw_path_get_status(path);
		int satisfied = (st == nw_path_status_satisfied || st == nw_path_status_satisfiable) ? 1 : 0;
		char chosen[64];
		chosen[0] = '\0';
		char *out = chosen;
		size_t out_cap = sizeof(chosen);
		if (satisfied) {
			nw_path_enumerate_interfaces(path, ^bool(nw_interface_t iface) {
				if (nw_interface_get_type(iface) == nw_interface_type_loopback) {
					return true;
				}
				const char *name = nw_interface_get_name(iface);
				if (name != NULL && name[0] != '\0') {
					strlcpy(out, name, out_cap);
					return false;
				}
				return true;
			});
		}
		icebowTsnetOnPathUpdate(chosen, satisfied);
	});
	nw_path_monitor_start(mon);
}
