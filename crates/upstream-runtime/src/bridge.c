/* CyberDog integration adapter. Upstream sources in ../vendor remain unchanged. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <time.h>
#ifdef _WIN32
#include <windows.h>
#endif
#include "fixscript.h"
#include "fixio.h"
#include "fixtask.h"
#include "browser.h"
#include "util.h"
#include "network_guard.h"
#include "selector_guard.h"
#include "embedded_assets.h"

#ifdef _WIN32
#define CD_THREAD_LOCAL __declspec(thread)
#else
#define CD_THREAD_LOCAL _Thread_local
#endif

typedef char *(*CdCallback)(void *, const char *, int *);
typedef void (*CdDropCallback)(void *);
typedef struct CdRegistration {
    char *name;
    CdCallback callback;
    void *data;
    CdDropCallback drop;
    struct CdRegistration *next;
} CdRegistration;
typedef struct CdRuntime {
    Heap *heap;
    char *module_root;
    char *scripts_root;
    char *profile;
    char *resource_root;
    char *logs;
    size_t log_length;
    int timeout_ms;
    CdRegistration *callbacks;
    uint64_t deadline_ms;
    volatile int references;
    volatile int closing;
    volatile int log_lock;
} CdRuntime;

static CD_THREAD_LOCAL CdRuntime *current_runtime;
static Heap *create_heap(void *data);
static Script *load_outer(Heap *heap, const char *name, Value *error, void *data);
static uint64_t now_ms(void) {
#ifdef _WIN32
    return GetTickCount64();
#else
    struct timespec now;clock_gettime(CLOCK_MONOTONIC,&now);return (uint64_t)now.tv_sec*1000+(uint64_t)now.tv_nsec/1000000;
#endif
}
static void runtime_release(void *data) {
    CdRuntime *runtime=data;
    if(__sync_sub_and_fetch(&runtime->references,1)!=0)return;
    CdRegistration *r=runtime->callbacks;
    while(r) { CdRegistration *next=r->next;if(r->drop)r->drop(r->data);free(r->name);free(r);r=next; }
    free(runtime->module_root);free(runtime->scripts_root);free(runtime->profile);free(runtime->resource_root);free(runtime->logs);free(runtime);
}
static void lock_logs(CdRuntime *runtime) { while(__sync_lock_test_and_set(&runtime->log_lock,1)){} }
static void unlock_logs(CdRuntime *runtime) { __sync_lock_release(&runtime->log_lock); }


static int safe_name(const char *name) {
    const char *part = name;
    if (!name || !*name || *name == '/' || strchr(name, '\\') || strchr(name, ':')) return 0;
    for (const char *p=name;;p++) {
        if (*p=='/' || !*p) {
            size_t len=(size_t)(p-part);
            if (!len || (len==1 && part[0]=='.') || (len==2 && part[0]=='.' && part[1]=='.')) return 0;
            if (!*p) break;
            part=p+1;
        }
    }
    return 1;
}
static const CdAsset *asset(const char *prefix,const char *name) {
    size_t plen=strlen(prefix);
    for (const CdAsset *a=cd_assets;a->name;a++) {
        if (!strncmp(a->name,prefix,plen) && !strcmp(a->name+plen,name)) return a;
    }
    return NULL;
}
static char *disk_bytes(const char *root,const char *name,size_t *length) {
    if (!root || !*root) return NULL;
    size_t len=strlen(root)+strlen(name)+2;
    char *path=malloc(len); if (!path) return NULL;
    snprintf(path,len,"%s/%s",root,name);
    FILE *f=fopen(path,"rb"); free(path); if (!f) return NULL;
    if (fseek(f,0,SEEK_END) || ftell(f)<0) { fclose(f); return NULL; }
    long size=ftell(f); if (size>16*1024*1024 || fseek(f,0,SEEK_SET)) { fclose(f); return NULL; }
    char *source=malloc((size_t)size+1);
    if (!source) { fclose(f); return NULL; }
    if (fread(source,1,(size_t)size,f)!=(size_t)size) { free(source); fclose(f); return NULL; }
    source[size]=0; if(length)*length=(size_t)size; fclose(f); return source;
}
static char *disk_source(const char *root,const char *name) { return disk_bytes(root,name,NULL); }
static void limit_heap(Heap *heap,CdRuntime *runtime) {
    uint64_t deadline=runtime?__atomic_load_n(&runtime->deadline_ms,__ATOMIC_ACQUIRE):now_ms()+30000;
    uint64_t now=now_ms();
    int remaining=deadline>now?(int)(deadline-now):1;
    if(remaining<1)remaining=1;
    fixscript_set_time_limit(heap,remaining);
    fixscript_set_max_stack_size(heap,1024*1024);
}
static Script *load_named(Heap *heap,const char *name,Value *error,CdRuntime *runtime,int scripts) {
    if(runtime && __atomic_load_n(&runtime->closing,__ATOMIC_ACQUIRE)) {
        if(error)*error=fixscript_create_string(heap,"CyberDog script runtime has closed",-1);
        return NULL;
    }
    if (!safe_name(name)) {
        if (error) *error=fixscript_create_error_string(heap,"invalid module path");
        return NULL;
    }
    limit_heap(heap,runtime);
    size_t size=strlen(name)+5;
    char *filename=malloc(size); if (!filename) { if (error) fixscript_error(heap,error,FIXSCRIPT_ERR_OUT_OF_MEMORY); return NULL; }
    snprintf(filename,size,"%s.fix",name);
    Script *cached=fixscript_get(heap,filename);
    if (cached) { free(filename); return cached; }
    char *source=NULL;
    if (scripts && runtime) {
        size_t len=strlen(runtime->profile)+9;
        char *user=malloc(len);
        if (user) { snprintf(user,len,"%s/scripts",runtime->profile); source=disk_source(user,filename); free(user); }
    }
    if (!source && runtime) source=disk_source(scripts?runtime->scripts_root:runtime->module_root,filename);
    const CdAsset *embedded=NULL;
    if (!source) embedded=asset(scripts?"script/":"module/",filename);
    if (!source && !embedded) {
        if (error) {
            char *message=malloc(strlen(name)+32);
            if (message) { sprintf(message,"script %s not found",name); *error=fixscript_create_string(heap,message,-1); free(message); }
        }
        free(filename); return NULL;
    }
    Script *result=fixscript_load(heap,source?source:(const char *)embedded->bytes,filename,error,
        scripts?(LoadScriptFunc)script_load_file:load_outer,
        scripts?(void *)"scripts":(void *)runtime);
    free(source); free(filename); return result;
}
static Script *load_outer(Heap *heap,const char *name,Value *error,void *data) {
    CdRuntime *runtime=data?data:current_runtime;
    return load_named(heap,name,error,runtime,0);
}
/* Overrides util.c's executable-relative loader for original nested script.c. */
Script *script_load_file(Heap *heap,const char *name,Value *error,const char *dirname) {
    (void)dirname;
    return load_named(heap,name,error,current_runtime,1);
}

static Value executable_path(Heap *heap,Value *error,int count,Value *args,void *data) {
    (void)error; (void)count; (void)args;
    CdRuntime *runtime=data?data:current_runtime;
    return fixscript_create_string(heap,runtime?runtime->resource_root:"",-1);
}
static Value deny_network(Heap *heap,Value *error,int count,Value *args,void *data) {
    (void)count;(void)args;(void)data;
    *error=fixscript_create_error_string(heap,"CyberDog network policy is not configured");
    return fixscript_int(0);
}
static Value network_check_default(Heap *heap,Value *error,int count,Value *args,void *data) {
    (void)heap;(void)error;(void)count;(void)args;(void)data;return fixscript_int(0);
}
static Value callback_native(Heap *heap,Value *error,int count,Value *args,void *data) {
    CdRegistration *registration=data;
    char *input=NULL;
    if (count>0) {
        int status=fixscript_get_string(heap,args[0],0,-1,&input,NULL);
        if (status) return fixscript_error(heap,error,status);
    }
    int failed=0;
    char *output=registration->callback(registration->data,input?input:"",&failed);
    free(input);
    if (!output) { *error=fixscript_create_error_string(heap,"native callback returned no result"); return fixscript_int(0); }
    Value result;
    if (failed) { *error=fixscript_create_error_string(heap,output); result=fixscript_int(0); }
    else result=fixscript_create_string(heap,output,-1);
    free(output);
    return result;
}
static Value capture_log(Heap *heap,Value *error,int count,Value *args,void *data) {
    (void)count;(void)data;
    char *text=NULL;
    int status=fixscript_is_string(heap,args[0])?fixscript_get_string(heap,args[0],0,-1,&text,NULL):fixscript_to_string(heap,args[0],0,&text,NULL);
    if (status) return fixscript_error(heap,error,status);
    CdRuntime *runtime=current_runtime;
    if (runtime && text) {
        lock_logs(runtime);
        size_t len=strlen(text);
        if (runtime->log_length+len<256*1024) {
            char *buffer=realloc(runtime->logs,runtime->log_length+len+2);
            if (buffer) { runtime->logs=buffer; memcpy(buffer+runtime->log_length,text,len); runtime->log_length+=len; buffer[runtime->log_length++]='\n'; buffer[runtime->log_length]=0; }
        }
        unlock_logs(runtime);
    }
    free(text);return fixscript_int(0);
}
/* Resource keeps upstream byte-array semantics while honoring profile overrides
 * and embedded distribution assets. No process working-directory changes. */
static Value resource_get(Heap *heap,Value *error,int count,Value *args,void *data) {
    (void)count;(void)data;
    CdRuntime *runtime=current_runtime;
    char *name=NULL;
    int status=fixscript_get_string(heap,args[0],0,-1,&name,NULL);
    if(status)return fixscript_error(heap,error,status);
    if(!safe_name(name)) { free(name);*error=fixscript_create_error_string(heap,"invalid resource path");return fixscript_int(0); }
    char *buffer=NULL;
    size_t length=0;
    if(runtime) {
        size_t len=strlen(runtime->profile)+9;
        char *user=malloc(len);
        if(user) { snprintf(user,len,"%s/scripts",runtime->profile);buffer=disk_bytes(user,name,&length);free(user); }
        if(!buffer)buffer=disk_bytes(runtime->scripts_root,name,&length);
    }
    const CdAsset *embedded=buffer?NULL:asset("script/",name);
    free(name);
    if(!buffer && !embedded) { *error=fixscript_create_error_string(heap,"script resource not found");return fixscript_int(0); }
    Value value=fixscript_create_byte_array(heap,buffer?buffer:(const char*)embedded->bytes,buffer?(int)length:(int)embedded->len);
    free(buffer);return value;
}
/* Compile-time adapters keep all upstream vendored source files byte-identical. */
Heap *cyberdog_script_create_heap(void) {
    Heap *heap=fixscript_create_heap();
    if (heap) limit_heap(heap,current_runtime);
    return heap;
}
void cyberdog_script_register_native_func(Heap *heap,const char *name,NativeFunc function,void *data) {
    if (!strcmp(name,"log#1")) { fixscript_register_native_func(heap,name,capture_log,NULL); }
    else if (!strcmp(name,"resource_get#1")) { fixscript_register_native_func(heap,name,resource_get,NULL); }
    else if (!cyberdog_try_register_selector(heap,name,function,data)) fixscript_register_native_func(heap,name,function,data);
}
static Heap *create_heap(void *data) {
    CdRuntime *runtime=data;
    current_runtime=runtime;
    __sync_add_and_fetch(&runtime->references,1);
    Heap *heap=fixscript_create_heap();
    if (!heap) { runtime_release(runtime);return NULL; }
    fixscript_register_cleanup(heap,runtime_release,runtime);
    fixscript_set_time_limit(heap,30000);
    fixscript_set_max_stack_size(heap,1024*1024);
    fixio_register_functions(heap);
    fixtask_register_functions(heap,create_heap,runtime,load_outer,runtime);
    register_bigint_functions(heap);register_crypto_functions(heap);register_util_functions(heap);register_script_functions(heap);register_css_functions(heap);
    fixscript_register_native_func(heap,"get_executable_path#0",executable_path,runtime);
    fixscript_register_native_func(heap,"cyberdog_approve_host#1",deny_network,NULL);
    fixscript_register_native_func(heap,"cyberdog_network_check#0",network_check_default,NULL);
    fixscript_register_native_func(heap,"log#1",capture_log,NULL);
    CdRegistration *head=__atomic_load_n(&runtime->callbacks,__ATOMIC_ACQUIRE);
    for (CdRegistration *r=head;r;r=r->next) {
        int newest=1;
        for(CdRegistration *prior=head;prior!=r;prior=prior->next) if(!strcmp(prior->name,r->name)) { newest=0;break; }
        if(newest)fixscript_register_native_func(heap,r->name,callback_native,r);
    }
    cyberdog_install_network_guards(heap,32*1024*1024,runtime->timeout_ms);
    return heap;
}

CdRuntime *cyberdog_runtime_new(const char *modules,const char *scripts,const char *profile) {
    CdRuntime *runtime=calloc(1,sizeof(*runtime));
    if (!runtime) return NULL;
    runtime->module_root=strdup(modules);runtime->scripts_root=strdup(scripts);runtime->profile=strdup(profile);runtime->timeout_ms=30000;runtime->references=1;runtime->deadline_ms=now_ms()+30000;
    runtime->resource_root=malloc(strlen(profile)+10);sprintf(runtime->resource_root,"%s/upstream",profile);
    CdRuntime *previous=current_runtime;
    runtime->heap=create_heap(runtime);current_runtime=previous;
    if (!runtime->heap) { free(runtime->module_root);free(runtime->scripts_root);free(runtime->profile);free(runtime->resource_root);free(runtime);return NULL; }
    return runtime;
}
void cyberdog_runtime_free(CdRuntime *runtime) {
    if (!runtime) return;
    __atomic_store_n(&runtime->closing,1,__ATOMIC_RELEASE);
    CdRuntime *previous=current_runtime; current_runtime=runtime;
    fixscript_free_heap(runtime->heap);
    current_runtime=previous;
    runtime_release(runtime);
}
void cyberdog_runtime_set_time_limit(CdRuntime *runtime,int milliseconds) { runtime->timeout_ms=milliseconds<1?1:milliseconds; }
int cyberdog_runtime_register(CdRuntime *runtime,const char *name,CdCallback callback,void *data,CdDropCallback drop) {
    CdRegistration *r=calloc(1,sizeof(*r));if (!r)return 0;
    r->name=strdup(name);r->callback=callback;r->data=data;r->drop=drop;r->next=__atomic_load_n(&runtime->callbacks,__ATOMIC_ACQUIRE);__atomic_store_n(&runtime->callbacks,r,__ATOMIC_RELEASE);
    fixscript_register_native_func(runtime->heap,name,callback_native,r);return 1;
}
char *cyberdog_runtime_run(CdRuntime *runtime,const char *module,const char *function,const char *json,int *failed) {
    CdRuntime *previous=current_runtime;current_runtime=runtime;
    __atomic_store_n(&runtime->deadline_ms,now_ms()+(uint64_t)runtime->timeout_ms,__ATOMIC_RELEASE);
    fixscript_set_time_limit(runtime->heap,runtime->timeout_ms);
    cyberdog_network_begin(runtime->heap,32*1024*1024,runtime->timeout_ms);
    Value error=fixscript_int(0);
    Script *script=load_outer(runtime->heap,module,&error,runtime);
    char *output=NULL;
    if (!script) { *failed=1;output=strdup(fixscript_get_compiler_error(runtime->heap,error)); }
    else {
        Value argument=fixscript_create_string(runtime->heap,json,-1);
        Value result=fixscript_run(runtime->heap,script,function,&error,argument);
        if (error.value) { *failed=1;fixscript_to_string(runtime->heap,error,0,&output,NULL); }
        else {
            int status=fixscript_get_string(runtime->heap,result,0,-1,&output,NULL);
            if (status) { *failed=1;output=strdup("runner must return a JSON string"); }
        }
    }
    fixscript_collect_heap(runtime->heap);
    current_runtime=previous;
    return output?output:strdup("upstream runtime failed without a diagnostic");
}
char *cyberdog_runtime_take_logs(CdRuntime *runtime) {
    lock_logs(runtime);char *logs=runtime->logs;runtime->logs=NULL;runtime->log_length=0;unlock_logs(runtime);return logs?logs:strdup("");
}
char *cyberdog_copy_buffer(const char *bytes,size_t length) {
    char *result=malloc(length+1);if(!result)return NULL;memcpy(result,bytes,length);result[length]=0;return result;
}
void cyberdog_buffer_free(void *bytes) { free(bytes); }
size_t cyberdog_asset_count(void) { size_t n=0;while(cd_assets[n].name)n++;return n; }
const char *cyberdog_asset_name(size_t index) { return cd_assets[index].name; }
const unsigned char *cyberdog_asset_bytes(size_t index,size_t *length) { *length=cd_assets[index].len;return cd_assets[index].bytes; }
