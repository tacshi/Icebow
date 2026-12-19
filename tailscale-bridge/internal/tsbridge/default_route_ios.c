//go:build ios && cgo

#include <Network/Network.h>
#include <dispatch/dispatch.h>
#include <stdbool.h>
#include <string.h>

extern void icebowTsnetOnPathUpdate(const char *ifName, int satisfied, int expensive);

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
		int expensive = nw_path_is_expensive(path) ? 1 : 0;
		char chosen[256];
		chosen[0] = '\0';
		char *out = chosen;
		size_t out_cap = sizeof(chosen);
		__block size_t out_len = 0;
		if (satisfied) {
			nw_path_enumerate_interfaces(path, ^bool(nw_interface_t iface) {
				if (nw_interface_get_type(iface) == nw_interface_type_loopback) {
					return true;
				}
				const char *name = nw_interface_get_name(iface);
				if (name == NULL || name[0] == '\0') {
					return true;
				}
				size_t name_len = strlen(name);
				size_t needed = name_len + (out_len > 0 ? 1 : 0);
				if (out_len + needed >= out_cap) {
					return false;
				}
				if (out_len > 0) {
					out[out_len++] = ',';
				}
				memcpy(out + out_len, name, name_len);
				out_len += name_len;
				out[out_len] = '\0';
				return true;
			});
		}
		icebowTsnetOnPathUpdate(chosen, satisfied, expensive);
	});
	nw_path_monitor_start(mon);
}
