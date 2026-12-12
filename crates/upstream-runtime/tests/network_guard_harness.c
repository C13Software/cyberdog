/* Exercises the production network guard against fake native IO callbacks.
 * No sockets, external services, or real clipboard/profile state are used.
 * Fake FixScript FFI functions below implement only the registration and error
 * boundaries needed by this harness; the guard itself is compiled unchanged.
 */
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "network_guard.h"

typedef struct { const char *name; NativeFunc func; void *data; } Entry;
struct Heap {
    Entry entries[16]; int count; void *guard; HandleFreeFunc cleanup;
    int deny, cancelled, opens, reads, writes, copies, checks;
    char error_text[160];
};
void fixscript_register_heap_key(volatile int *key) { if (!*key) *key = 1; }
void *fixscript_get_heap_data(Heap *heap, int key) { (void)key; return heap->guard; }
int fixscript_set_heap_data(Heap *heap,int key,void *data,HandleFreeFunc cleanup) {
    (void)key; heap->guard=data; heap->cleanup=cleanup; return 0;
}
void fixscript_register_native_func(Heap *heap,const char *name,NativeFunc func,void *data) {
    for (int i=0;i<heap->count;i++) if (!strcmp(heap->entries[i].name,name)) {
        heap->entries[i].func=func; heap->entries[i].data=data; return;
    }
    heap->entries[heap->count++]=(Entry){name,func,data};
}
NativeFunc fixscript_get_native_func(Heap *heap,const char *name,void **data) {
    for (int i=0;i<heap->count;i++) if (!strcmp(heap->entries[i].name,name)) {
        *data=heap->entries[i].data; return heap->entries[i].func;
    }
    return NULL;
}
Value fixscript_create_error_string(Heap *heap,const char *message) {
    snprintf(heap->error_text,sizeof(heap->error_text),"%s",message); return fixscript_int(1);
}
static Value approve(Heap *heap,Value *error,int count,Value *params,void *data) {
    (void)params;(void)data; assert(count==1);
    if (heap->deny) *error=fixscript_create_error_string(heap,"blocked by host policy");
    return fixscript_int(0);
}
static Value check(Heap *heap,Value *error,int count,Value *params,void *data) {
    (void)params;(void)data; assert(count==0); heap->checks++;
    if (heap->cancelled) *error=fixscript_create_error_string(heap,"stopped");
    return fixscript_int(0);
}
static Value open_original(Heap *heap,Value *error,int count,Value *params,void *data) {
    (void)error;(void)count;(void)params;(void)data; heap->opens++; return fixscript_int(99);
}
static Value read_original(Heap *heap,Value *error,int count,Value *params,void *data) {
    (void)error;(void)count;(void)data; assert(params[4].value>=0 && params[4].value<=100);
    heap->reads++; return fixscript_int(heap->reads<3?0:(params[3].value<3?params[3].value:3));
}
static Value write_original(Heap *heap,Value *error,int count,Value *params,void *data) {
    (void)error;(void)count;(void)data; assert(params[4].value>=0 && params[4].value<=100);
    heap->writes++; return params[3];
}
static Value copy_original(Heap *heap,Value *error,int count,Value *params,void *data) {
    (void)error;(void)count;(void)params;(void)data; heap->copies++; return fixscript_int(0);
}
static Value invoke(Heap *heap,const char *name,int count,Value *params,Value *error) {
    void *data=NULL; NativeFunc func=fixscript_get_native_func(heap,name,&data);assert(func);
    *error=fixscript_int(0); return func(heap,error,count,params,data);
}
static void init(Heap *heap,int include_approval,size_t limit,int timeout) {
    memset(heap,0,sizeof(*heap));
    fixscript_register_native_func(heap,"tcp_connection_open#2",open_original,NULL);
    fixscript_register_native_func(heap,"tcp_connection_read#5",read_original,NULL);
    fixscript_register_native_func(heap,"tcp_connection_write#5",write_original,NULL);
    fixscript_register_native_func(heap,"script_set_byte_array#6",copy_original,NULL);
    if (include_approval) fixscript_register_native_func(heap,"cyberdog_approve_host#1",approve,NULL);
    fixscript_register_native_func(heap,"cyberdog_network_check#0",check,NULL);
    cyberdog_install_network_guards(heap,limit,timeout);
}
int main(void) {
    Heap heap; Value error,result; Value open_args[]={ {42,0},{443,0} };
    Value io_args[]={ {1,0},{2,1},{0,0},{3,0},{-1,0} };
    Value copy_args[]={ {1,1},{2,1},{0,0},{3,1},{0,0},{2,0} };
    init(&heap,1,16,10000);heap.deny=1;
    invoke(&heap,"tcp_connection_open#2",2,open_args,&error);
    assert(error.value && heap.opens==0 && strstr(heap.error_text,"blocked"));
    heap.deny=0;result=invoke(&heap,"tcp_connection_open#2",2,open_args,&error);
    assert(!error.value && result.value==99 && heap.opens==1);
    heap.cancelled=1;invoke(&heap,"tcp_connection_read#5",5,io_args,&error);
    assert(error.value && heap.reads==0 && !strcmp(heap.error_text,"stopped"));heap.cancelled=0;
    result=invoke(&heap,"tcp_connection_read#5",5,io_args,&error);
    assert(!error.value && result.value==3 && heap.reads==3);
    /* Raw byte accounting is shared between reads and writes. */
    cyberdog_network_begin(&heap,4,10000);
    result=invoke(&heap,"tcp_connection_read#5",5,io_args,&error);
    assert(!error.value && result.value==3);
    io_args[3]=fixscript_int(2);
    invoke(&heap,"tcp_connection_write#5",5,io_args,&error);
    assert(error.value && heap.writes==0 && strstr(heap.error_text,"size limit"));
    cyberdog_network_begin(&heap,4,10000);
    io_args[3]=fixscript_int(4);invoke(&heap,"tcp_connection_write#5",5,io_args,&error);
    assert(!error.value && heap.writes==1);
    io_args[3]=fixscript_int(1);invoke(&heap,"tcp_connection_write#5",5,io_args,&error);
    assert(error.value && heap.writes==1 && strstr(heap.error_text,"size limit"));
    cyberdog_network_begin(&heap,4,10000);
    invoke(&heap,"script_set_byte_array#6",6,copy_args,&error);assert(!error.value);
    invoke(&heap,"script_set_byte_array#6",6,copy_args,&error);assert(!error.value);
    copy_args[5]=fixscript_int(1);invoke(&heap,"script_set_byte_array#6",6,copy_args,&error);
    assert(error.value && heap.copies==2 && strstr(heap.error_text,"response size"));
    cyberdog_network_begin(&heap,4,10000);
    invoke(&heap,"script_set_byte_array#6",6,copy_args,&error);assert(!error.value && heap.copies==3);
    heap.cleanup(heap.guard);
    init(&heap,0,16,10000);invoke(&heap,"tcp_connection_open#2",2,open_args,&error);
    assert(error.value && heap.opens==0 && strstr(heap.error_text,"policy is not configured"));
    heap.cleanup(heap.guard);
    puts("network guard policy, cancellation, polling, wire/decoded limits, reset tests passed");
}
