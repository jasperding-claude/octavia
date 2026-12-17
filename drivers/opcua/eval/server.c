#include <open62541/server.h>
#include <open62541/server_config_default.h>
#include <stdio.h>

int main(int argc, char **argv) {
    UA_Server *server = UA_Server_new();
    UA_ServerConfig *config = UA_Server_getConfig(server);
    UA_Array_delete(config->serverUrls, config->serverUrlsSize, &UA_TYPES[UA_TYPES_STRING]);
    config->serverUrls = UA_String_new();
    config->serverUrlsSize = 1;
    *config->serverUrls = UA_STRING_ALLOC(argc > 1 ? argv[1] : "opc.tcp://127.0.0.1:4840/");
    UA_UInt16 ns = UA_Server_addNamespace(server, "urn:octavia:test");
    if (ns != 2) return 1;
    for (UA_UInt32 i = 1; i <= 1000; ++i) {
        char name[32];
        snprintf(name, sizeof name, "v%u", i);
        UA_VariableAttributes attr = UA_VariableAttributes_default;
        UA_Variant_setScalar(&attr.value, &i, &UA_TYPES[UA_TYPES_UINT32]);
        attr.displayName = UA_LOCALIZEDTEXT("en", name);
        attr.dataType = UA_TYPES[UA_TYPES_UINT32].typeId;
        attr.accessLevel = UA_ACCESSLEVELMASK_READ | UA_ACCESSLEVELMASK_WRITE;
        if (UA_Server_addVariableNode(server, UA_NODEID_NUMERIC(ns, i),
            UA_NODEID_NUMERIC(0, UA_NS0ID_OBJECTSFOLDER),
            UA_NODEID_NUMERIC(0, UA_NS0ID_ORGANIZES), UA_QUALIFIEDNAME(ns, name),
            UA_NODEID_NUMERIC(0, UA_NS0ID_BASEDATAVARIABLETYPE), attr, NULL, NULL))
            return 2;
    }
    return UA_Server_runUntilInterrupt(server);
}
