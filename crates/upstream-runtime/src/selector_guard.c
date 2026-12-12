/*
 * Compatibility adapter for the legacy [first,second] attribute syntax present
 * in the official FixBrowser 0.4 AMP script. Valid standard CSS selectors are
 * unchanged; quoted and escaped commas do not split attributes.
 */
#include "selector_guard.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    NativeFunc function;
    void *data;
} SelectorFunction;

static Value selector_call(Heap *heap, Value *error, int count, Value *params, void *data)
{
    SelectorFunction *function=data;
    if(count<2 || count>3) return function->function(heap,error,count,params,function->data);
    char *input=NULL;
    int status=fixscript_get_string(heap,params[1],0,-1,&input,NULL);
    if(status)return fixscript_error(heap,error,status);
    size_t len=strlen(input);
    char *normalized=malloc(len*2+1);
    if(!normalized) {free(input);return fixscript_error(heap,error,FIXSCRIPT_ERR_OUT_OF_MEMORY);}
    char quote=0;int bracket=0;size_t out=0;int changed=0;
    for(size_t i=0;i<len;i++) {
        char c=input[i];
        if(!quote && c=='/' && i+1<len && input[i+1]=='*') {
            normalized[out++]=input[i++];normalized[out++]=input[i];
            while(i+1<len) {
                c=input[++i];normalized[out++]=c;
                if(c=='*' && i+1<len && input[i+1]=='/') {normalized[out++]=input[++i];break;}
            }
            continue;
        }
        if(c=='\\' && i+1<len) { normalized[out++]=c;normalized[out++]=input[++i];continue; }
        if(bracket && (c=='\'' || c=='"')) { if(quote==c)quote=0;else if(!quote)quote=c; }
        if(!quote) {
            if(c=='[')bracket=1;
            else if(c==']')bracket=0;
            else if(c==',' && bracket) {normalized[out++]=']';normalized[out++]='[';changed=1;continue;}
        }
        normalized[out++]=c;
    }
    normalized[out]=0;free(input);
    if(!changed) { free(normalized);return function->function(heap,error,count,params,function->data); }
    Value arguments[3];memcpy(arguments,params,(size_t)count*sizeof(Value));
    arguments[1]=fixscript_create_string(heap,normalized,(int)out);free(normalized);
    fixscript_ref(heap,arguments[1]);
    Value result=function->function(heap,error,count,arguments,function->data);
    fixscript_unref(heap,arguments[1]);return result;
}
int cyberdog_try_register_selector(Heap *heap,const char *name,NativeFunc native,void *data)
{
    if(strcmp(name,"element_query#2") && strcmp(name,"element_query_all#2") && strcmp(name,"element_multiquery_add#3"))return 0;
    SelectorFunction *function=malloc(sizeof(*function));
    if(!function)return 0;
    function->function=native;function->data=data;
    fixscript_register_cleanup(heap,free,function);
    fixscript_register_native_func(heap,name,selector_call,function);
    return 1;
}
