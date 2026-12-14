from pathlib import Path
import json
r=Path(__file__).resolve().parents[3]; f=r/'fixtures/contracts/v1'
def save(n,v): (f/n).write_text(json.dumps(v,ensure_ascii=False,indent=2)+'\n')
u='00000000-0000-0000-0000-000000000001'
s=json.loads((r/'schemas/v1/contracts.json').read_text())['$defs']
def example(s):
 if 'const' in s:return s['const']
 if 'enum' in s:return s['enum'][0]
 if 'oneOf' in s:return example(s['oneOf'][0])
 if 'anyOf' in s:return None if any(x.get('type')=='null' for x in s['anyOf']) else example(s['anyOf'][0])
 t=s.get('type');t=t[0] if isinstance(t,list) else t
 if t=='object':return {k:example(v) for k,v in s['properties'].items()}
 if t=='array':return []
 if t=='boolean':return False
 if t=='integer':return 1
 if t=='null':return None
 if s.get('format')=='uuid':return u
 if s.get('format')=='date':return '2026-11-09'
 if s.get('format')=='date-time':return '2026-11-09T12:00:00Z'
 if 'pattern' in s:
  p=s['pattern']
  if p.startswith('^/'):return '/synthetic/archive'
  if '{2}' in p:return '00'
  return '0'*64 if '64' in p else '1'
 return 'synthetic'
# Values the tests rely on that the schema's first examples do not give.
curated=json.loads((f/'curated.json').read_text())
def kind(v,group):return dict(v,value=curated[group].get(v['kind'],v['value']))
records=[kind(example(x),'records') for x in s['AuthoritativeRecordV1']['oneOf']]
for record in records:
 if record['kind']=='AddressedParseProduct':record['value']['id']='00000000-0000-0000-0000-000000000002'
save('records.json',records)
save('command.json',example(s['CommandBodyV1']))
save('operations.json',[dict(example(s['CommandBodyV1']),operation=kind(example(x),'operations')) for x in s['CommandBodyV1']['properties']['operation']['oneOf']])
save('canonical.json',{'source':'RFC 8785 section 3.2.3 UTF16 property sorting and section 3.2.2.2 escaping','utf16':{'input':{'\u20ac':'Euro Sign','\r':'Carriage Return','\ufb33':'Hebrew Letter Dalet With Dagesh','1':'One','\U0001f600':'Emoji: Grinning Face','\u0080':'Control','\u00f6':'Latin Small Letter O With Diaeresis'},'expected_keys':['\r','1','\u0080','\u00f6','\u20ac','\U0001f600','\ufb33']},'escaping':{'input':'\u0000\b\t\n\f\r"\\/€','expected':'"\\u0000\\b\\t\\n\\f\\r\\"\\\\/€"'}})
save('bounds.json',{'scale19':{'coefficient':'1','scale':19,'unit_id':u},'minimum':{'coefficient':str(-2**127),'scale':0,'unit_id':u},'overflow':{'coefficient':str(2**127),'scale':0,'unit_id':u}})
save('temporal.json',{'kind':'Date','civil':'2026-11-09','original_text':'11/09/2026'})
save('dtos.json',{name:curated['dtos'].get(name,example(s[name])) for name in ['ReadBasis','DomainCommitV1','CommandResultV1','PreviewV1','QueryV1','QueryResponseV1','DecisionPlan','SegmentReplacementV1','OrganizationChangeV1']})
save('requests.json',[example(v) for v in s['RequestV1']['oneOf']])
save('queries.json',[example(v) for v in s['QueryV1']['oneOf']])
save('responses.json',[example(v) for v in s['ResponseV1']['oneOf']])
save('maintenance.json',[example(v) for v in s['MaintenanceRequestV1']['oneOf']])
save('maintenance-responses.json',[example(v) for v in s['MaintenanceResponseV1']['oneOf']])

import hashlib
body=json.loads((f/'command.json').read_text())
preimage=json.dumps(body,ensure_ascii=False,sort_keys=True,separators=(',',':')).encode()
save('command-digest.json',{'canonical_utf8':preimage.decode(),'sha256':hashlib.sha256(preimage).hexdigest()})

# One value of each valuation and basis read result, and of each variant of
# the enums those results hold.
def variants(v):return [example(x) for x in v['oneOf']] if 'oneOf' in v else [example(v)]
def held(v,kind):return next(x for x in v['oneOf'] if x['properties']['kind']['const']==kind)['properties']['value']
# Each investment query's output, holding one value of its read's result.
def output(kind,name,many=False):v=example(s[name]);return {'kind':kind,'value':[v] if many else v}
investments=[output('Valuation','AccountValuationV1'),output('Allocation','AllocationV1'),output('ReportedValues','ReportedValueV1',True),output('Lots','LotV1',True)]+[{'kind':'Unrealized','value':v} for v in variants(s['UnrealizedV1'])]
save('query-outputs.json',{'aggregate':[example(v) for v in s['AggregateV1']['oneOf']], 'history':example(s['HistoryResponseV1']),'explanation':example(s['ExplanationV1']),**curated['query_outputs'],'investments':investments})

gap=held(s['UnrealizedV1'],'Unavailable')['properties']['reason']
reads=['AccountValuationV1','AllocationV1','ReportedValueV1','LotV1','BasisResultV1','UnrealizedV1']
save('investment-results.json',{**{n:variants(s[n]) for n in reads},
 'HoldingValueV1':variants(s['AccountValuationV1']['properties']['positions']['items']['properties']['value']),
 'UnknownValueV1':variants(held(gap,'NoValue')),
 'UnknownBasisV1':variants(held(s['BasisResultV1'],'Unknown')['properties']['reason']),
 'UnrealizedGapV1':variants(gap)})

# The MCP bridge's tools. Each tool's input is the payload of the request it
# sends, so its input schema is that payload's schema.
def payload(group,kind):return held(s[group],kind)
body=s['CommandBodyV1'];propose=dict(body,properties=dict(body['properties'],operation=next(x for x in body['properties']['operation']['oneOf'] if x['properties']['kind']['const']=='ProposeOrganization')))
save('mcp-tools.json',[{'name':n,'description':d,'inputSchema':i} for n,i,d in [
 ('directory_v1',payload('RequestV1','Directory'),'Lists the accounts, components, units, parties, categories and tags the owner lets this agent read, one page per call, with the dataset ID, commit and versions a query basis needs. Send null for the first page and the previous page\'s next_cursor after it.'),
 ('query_position_v1',payload('QueryV1','QueryPosition'),'Reads the balances of readable accounts and components at a basis built from directory_v1.'),
 ('query_history_v1',payload('QueryV1','QueryHistory'),'Reads the history of readable accounts at a basis built from directory_v1.'),
 ('query_report_v1',payload('QueryV1','QueryReport'),'Reads a report over readable accounts at a basis built from directory_v1.'),
 ('query_review_v1',payload('QueryV1','QueryReview'),'Reads the review inbox for legs on readable accounts at a basis built from directory_v1.'),
 ('propose_organization_v1',propose,'Records a proposal of a party, category or tag for legs on readable accounts. It sets no value, and only the owner can adopt it. Keep the command_id: if the answer is lost, command_result_v1 finds it.'),
 ('command_result_v1',payload('RequestV1','GetCommandResult'),'Looks up what became of a proposal by its dataset ID, command ID and digest, after an answer was lost.')]])
